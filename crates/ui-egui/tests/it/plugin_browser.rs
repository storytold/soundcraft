//! The Plugin Browser, driven by keyboard: search, move down the list, insert, mark, and what it announces.
use egui::{Event, Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::plugin_browser::{self, Side};
use soundcraft_ui_egui::{Services, SoundApp};

pub(crate) fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    harness_sized(app, vec2(1600.0, 1000.0))
}

fn harness_sized(app: SoundApp, size: egui::Vec2) -> Harness<'static, SoundApp> {
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(size).build_ui_state(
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

pub(crate) fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.key_press(key);
    h.run_steps(2);
}

/// An app with one audio track named Voice, selected or not.
pub(crate) fn app(select: bool) -> SoundApp {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let t = app.run("track.new", json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap_or(1);
    let tracks = if select { json!([t]) } else { json!([]) };
    app.run("edit.select", json!({"tracks": tracks, "start": 0, "end": 48_000})).unwrap();
    app
}

/// The browser open on every plugin.
fn open(mut h: Harness<'static, SoundApp>) -> Harness<'static, SoundApp> {
    h.state_mut().run("window.plugin_browser", json!({})).unwrap();
    h.state_mut().plugin_browser.side = Side::All;
    h.run_steps(4);
    h
}

fn opened(select: bool) -> Harness<'static, SoundApp> {
    open(harness(app(select)))
}

/// An effect whose name, typed in the search, matches it alone.
pub(crate) fn unique_effect() -> (String, String) {
    let mut e = soundcraft_engine::Engine::default();
    let v = e.execute("plugins.list", &json!({"kind": "effect"})).unwrap();
    let all = v["plugins"].as_array().unwrap().clone();
    let named = |p: &serde_json::Value| p["name"].as_str().unwrap_or_default().to_lowercase();
    all.iter()
        .find(|p| all.iter().filter(|q| named(q).contains(&named(p))).count() == 1)
        .map(|p| (p["id"].as_str().unwrap().to_string(), p["name"].as_str().unwrap().to_string()))
        .expect("an effect with a name of its own")
}

fn focused(h: &Harness<'_, SoundApp>) -> Option<egui::Id> {
    h.ctx.memory(|m| m.focused())
}

fn voice_inserts(h: &Harness<'_, SoundApp>) -> Vec<String> {
    let s = h.state().engine.session();
    s.tracks.iter().find(|t| t.name == "Voice").unwrap().mixer.inserts.iter().flatten().map(|i| i.plugin.clone()).collect()
}

fn search(h: &mut Harness<'_, SoundApp>, text: &str) {
    h.event(Event::Text(text.to_string()));
    h.run_steps(3);
}

#[test]
fn typing_then_down_and_enter_inserts_the_match_on_the_selected_track() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = opened(true);
    assert_eq!(focused(&h), Some(plugin_browser::search_id()), "typing filters at once");
    let (id, name) = unique_effect();
    search(&mut h, &name);
    let note = h.state().plugin_browser.note.clone();
    assert_eq!(note, "1 match", "the count is announced while the search keeps focus");
    press(&mut h, Key::ArrowDown);
    assert_eq!(focused(&h), Some(plugin_browser::line_id(&id, None)), "Down from the search moves egui's focus to the match");
    press(&mut h, Key::Enter);
    assert_eq!(voice_inserts(&h), vec![id], "{name} was inserted on the selected track");
}

#[test]
fn a_search_with_no_match_says_so_in_the_live_region() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = opened(true);
    search(&mut h, "zzzzqq");
    assert!(h.state().plugin_browser.note.contains("No plugins match"), "{}", h.state().plugin_browser.note);
}

#[test]
fn up_and_down_move_the_focus_and_escape_returns_to_the_search() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = opened(true);
    press(&mut h, Key::ArrowDown);
    let first = focused(&h).expect("a row has focus");
    press(&mut h, Key::ArrowDown);
    let second = focused(&h).expect("a row has focus");
    assert_ne!(first, second, "Down moves to the next row");
    assert_ne!(second, plugin_browser::search_id());
    press(&mut h, Key::ArrowUp);
    assert_eq!(focused(&h), Some(first), "Up comes back");
    press(&mut h, Key::Escape);
    assert_eq!(focused(&h), Some(plugin_browser::search_id()), "Escape goes back to the search field");
}

#[test]
fn f_marks_the_focused_plugin_and_says_so_in_the_window_and_the_status_line() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = opened(true);
    let (id, name) = unique_effect();
    search(&mut h, &name);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::F);
    let v = h.state_mut().engine.execute("plugins.list", &json!({"favorites": true})).unwrap();
    assert_eq!(v["plugins"][0]["id"], json!(id), "the engine has the mark, so an agent sees it too");
    let note = h.state().plugin_browser.note.clone();
    assert!(note.starts_with(&format!("{name} is a favorite")), "{note}");
    assert_eq!(h.state().ui.status, note, "the status line has the same result, not an older one");
    let label = h.get_by_label_contains(&format!("{name}, ")).accesskit_node().label().unwrap_or_default();
    assert!(label.ends_with("favorite"), "the row's name states the mark: {label}");
}

#[test]
fn h_hides_the_focused_plugin() {
    let mut h = opened(true);
    let (id, name) = unique_effect();
    search(&mut h, &name);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::H);
    assert!(h.query_by_label_contains(&format!("{name}, ")).is_none(), "a hidden plugin leaves the list");
    let v = h.state_mut().engine.execute("plugins.list", &json!({"hidden": true})).unwrap();
    assert_eq!(v["plugins"][0]["id"], json!(id));
}

#[test]
fn insert_with_no_selected_track_says_why_instead_of_failing_quietly() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = opened(false);
    let (_, name) = unique_effect();
    search(&mut h, &name);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Enter);
    assert!(voice_inserts(&h).is_empty(), "nothing was inserted");
    let note = h.state().plugin_browser.note.clone();
    assert!(note.starts_with(&format!("{name} not inserted")), "the window says why: {note}");
    assert!(h.query_by_label_contains("not inserted").is_some(), "and the reason is on screen, in the live region");
}

#[test]
fn the_list_is_read_once_not_every_frame() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = opened(true);
    let before = h.state().plugin_browser.lists_read();
    h.run_steps(20);
    assert_eq!(h.state().plugin_browser.lists_read(), before, "an idle window doesn't ask the engine again");
}

#[test]
fn engine_warnings_show_in_the_window_and_the_status_line() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let dir = std::env::temp_dir().join(format!("sc-plugin-browser-warn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugins.json"), b"{ not json").unwrap();
    let mut engine = soundcraft_engine::Engine::default();
    engine.set_settings_dir(&dir);
    let h = open(harness(SoundApp::new(engine, None, Services::default())));
    assert!(h.state().ui.status.contains("plugin favorites not read"), "{}", h.state().ui.status);
    assert!(h.state().plugin_browser.note.contains("plugin favorites not read"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_mark_that_could_not_be_saved_keeps_its_announcement_after_the_list_is_read_again() {
    let _hosts = crate::plugin_manager::stable_hosts();
    // A settings folder that can't be made: its path runs through a file.
    let base = std::env::temp_dir().join(format!("soundcraft-browser-unsaved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("a-file"), b"").unwrap();
    let mut h = opened(true);
    h.state_mut().engine.set_settings_dir(&base.join("a-file").join("settings"));
    let (_, name) = unique_effect();
    search(&mut h, &name);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::F);
    h.run_steps(4);
    let note = h.state().plugin_browser.note.clone();
    assert!(note.starts_with(&name) && note.contains("for this session only"), "the read that followed kept the result: {note}");
    assert!(note.contains("not saved"), "the engine's reason is in the same announcement: {note}");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_mark_changed_meanwhile_by_an_agent_is_announced_as_the_engine_left_it() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = opened(true);
    let (id, name) = unique_effect();
    search(&mut h, &name);
    press(&mut h, Key::ArrowDown);
    h.state_mut().engine.execute("plugins.set_favorite", &json!({"plugin": id, "value": true})).unwrap();
    press(&mut h, Key::F);
    let note = h.state().plugin_browser.note.clone();
    assert!(note.starts_with(&format!("{name} is no longer a favorite")), "F toggled the agent's mark off, and says so: {note}");
}

#[test]
fn recent_lists_what_was_inserted_lately() {
    let mut h = harness(app(true));
    let (id, name) = unique_effect();
    h.state_mut().run("mix.insert", json!({"plugin": id})).unwrap();
    let mut h = open(h);
    h.state_mut().plugin_browser.side = Side::Recent;
    h.run_steps(3);
    assert!(h.query_by_label_contains(&format!("{name}, ")).is_some(), "{name} is in Recent");
    assert!(h.query_by_label_contains("Nothing inserted lately").is_none());
}

#[test]
fn reopening_by_docking_reads_marks_changed_while_closed() {
    let mut h = opened(true);
    let (id, name) = unique_effect();
    h.state_mut().run("ui.dock", json!({"operation": "close", "panel": "pluginBrowser"})).unwrap();
    h.run_steps(3);
    assert!(!h.state().ui.show_plugin_browser);
    h.state_mut().engine.execute("plugins.set_favorite", &json!({"plugin": id, "value": true})).unwrap();
    h.state_mut().run("ui.dock", json!({"operation": "open", "panel": "pluginBrowser"})).unwrap();
    h.run_steps(4);
    let label = h.get_by_label_contains(&format!("{name}, ")).accesskit_node().label().unwrap_or_default();
    assert!(label.ends_with("favorite"), "the reopened window shows the new mark: {label}");
}

#[test]
fn it_opens_as_a_floating_window_and_the_window_menu_toggles_it() {
    use soundcraft_ui_egui::docking::Panel;
    let mut h = opened(true);
    let layout = h.state().ui.docking.layout();
    assert!(layout.floating.iter().any(|w| w.contains(&Panel::PluginBrowser)), "the full browser floats");
    assert_eq!(focused(&h), Some(plugin_browser::search_id()), "with the keyboard in its search");
    h.state_mut().run("window.plugin_browser", json!({})).unwrap();
    h.run_steps(3);
    assert!(!h.state().ui.show_plugin_browser);
    assert!(!h.state().ui.docking.layout().contains(&Panel::PluginBrowser));
}

#[test]
fn the_result_line_is_a_polite_live_region() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = opened(false);
    let (_, name) = unique_effect();
    search(&mut h, &name);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Enter);
    let node = h.get_by_label_contains("not inserted");
    assert_eq!(node.accesskit_node().live(), egui::accesskit::Live::Polite, "read out when it changes");
}

#[test]
fn a_change_from_elsewhere_has_the_open_browser_read_again() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = opened(true);
    let (id, _) = unique_effect();
    let before = h.state().plugin_browser.lists_read();
    h.state_mut().engine.execute("plugins.set_favorite", &json!({"plugin": id, "value": true})).unwrap();
    h.run_steps(3);
    assert!(h.state().plugin_browser.lists_read() > before, "the change made elsewhere is read");
    let after = h.state().plugin_browser.lists_read();
    h.run_steps(10);
    assert_eq!(h.state().plugin_browser.lists_read(), after, "and idle frames don't read again");
}

#[test]
fn a_docking_reopen_forgets_the_slot_it_was_opened_for() {
    let mut h = opened(true);
    let v = h.state().engine.session().tracks.iter().find(|t| t.name == "Voice").unwrap().id;
    h.state_mut().plugin_browser.open_for(plugin_browser::Target::Insert(v, 2));
    h.run_steps(2);
    h.state_mut().run("ui.dock", json!({"operation": "close", "panel": "pluginBrowser"})).unwrap();
    h.run_steps(3);
    h.state_mut().run("ui.dock", json!({"operation": "open", "panel": "pluginBrowser"})).unwrap();
    h.run_steps(4);
    assert_eq!(h.state().plugin_browser.target, None, "a pick goes to the selected track, as opening from the menu does");
}

#[test]
fn a_search_finds_the_category_as_shown_in_the_interface_language() {
    let mut h = opened(true);
    h.state_mut().ui.language = soundcraft_ui_egui::localization::Language::PortugueseBrazil;
    h.run_steps(2);
    search(&mut h, "dinâmica");
    assert!(!h.state().plugin_browser.note.contains("No plugins match"), "{}", h.state().plugin_browser.note);
}

/// Plugins that a scan or an agent adds or hides above the focused line move it out of view: the list follows it, so the
/// arrow keys go on from there.
#[test]
fn the_focused_line_keeps_the_keyboard_when_the_list_changes_above_it() {
    let _hosts = crate::plugin_manager::stable_hosts();
    for middle in [true, false] {
        let mut h = open(harness_sized(app(true), vec2(1600.0, 360.0)));
        let v = h.state_mut().engine.execute("plugins.list", &json!({})).unwrap();
        let mut all: Vec<(String, String)> = v["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["name"].as_str().unwrap_or_default().to_lowercase(), p["id"].as_str().unwrap_or_default().to_string()))
            .collect();
        all.sort();
        let ids: Vec<&str> = all.iter().map(|(_, id)| id.as_str()).collect();
        let line = |at: usize| Some(plugin_browser::line_id(ids[at], None));
        let drawn = |h: &Harness<'_, SoundApp>, at: usize| h.ctx.read_response(plugin_browser::line_id(ids[at], None));
        // The list draws one line more than it has room for. That one comes back drawn, but out of view.
        let below = (0..ids.len()).take_while(|at| drawn(&h, *at).is_some()).count() - 1;
        assert!(!drawn(&h, below).unwrap().interact_rect.is_positive() && below + 1 < ids.len());
        let at = if middle { ids.len() / 2 } else { below };
        for _ in 0..=at {
            press(&mut h, Key::ArrowDown);
        }
        assert_eq!(focused(&h), line(at));
        for hidden in [true, false] {
            for id in &ids[..at] {
                h.state_mut().engine.execute("plugins.set_hidden", &json!({"plugin": id, "value": hidden})).unwrap();
            }
            // Longer than the list takes to scroll there.
            h.run_steps(30);
            assert_eq!(focused(&h), line(at), "line {at} keeps the keyboard, plugins above it hidden: {hidden}");
            let seen = drawn(&h, at).unwrap();
            assert!(seen.interact_rect.height() > seen.rect.height() - 1.0, "and is in view, plugins above it hidden: {hidden}: {seen:?}");
        }
        press(&mut h, Key::ArrowDown);
        assert_eq!(focused(&h), line(at + 1), "Down goes on from there");
    }
}

/// Down goes on to a line that isn't drawn yet from wherever the list was scrolled to, also with lines cut off at both
/// edges.
#[test]
fn down_reaches_a_line_past_the_edge_wherever_the_list_was_scrolled() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = open(harness_sized(app(true), vec2(1600.0, 360.0)));
    let v = h.state_mut().engine.execute("plugins.list", &json!({})).unwrap();
    let ids: Vec<&str> = v["plugins"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap_or_default()).collect();
    // The lines drawn now, from the top down.
    let drawn = |h: &Harness<'_, SoundApp>| {
        let mut lines: Vec<_> = ids.iter().filter_map(|id| h.ctx.read_response(plugin_browser::line_id(id, None))).collect();
        lines.sort_by(|a, b| a.rect.min.y.total_cmp(&b.rect.min.y));
        lines
    };
    // The list stops at every place within a line of 30 points.
    for down in [0.0, 5.0, 10.0, 15.0, 20.0, 25.0] {
        for by in [10_000.0, -down] {
            let over = drawn(&h)[2].rect.center();
            h.event(Event::PointerMoved(over));
            h.event(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, by),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
                source: egui::MouseWheelSource::Wheel,
            });
            h.run_steps(30);
        }
        let last = drawn(&h).pop().unwrap();
        h.ctx.memory_mut(|m| m.request_focus(last.id));
        h.run_steps(1);
        press(&mut h, Key::ArrowDown);
        h.run_steps(30);
        let lines = drawn(&h);
        let at = lines.iter().position(|l| Some(l.id) == focused(&h)).expect("a line drawn has the keyboard");
        assert_eq!(lines[at - 1].id, last.id, "scrolled by {down}: the one after the last line drawn before");
        assert!(lines[at].interact_rect.height() > lines[at].rect.height() - 1.0, "scrolled by {down}, it is in view: {:?}", lines[at]);
    }
}

/// A change made elsewhere that alters what the search matches is announced with the new count.
#[test]
fn a_change_from_elsewhere_recounts_the_search_in_the_live_region() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = opened(true);
    let (id, name) = unique_effect();
    search(&mut h, &name);
    assert!(h.state().plugin_browser.note.contains("1 match"), "{}", h.state().plugin_browser.note);
    h.state_mut().engine.execute("plugins.set_hidden", &json!({"plugin": id, "value": true})).unwrap();
    h.run_steps(3);
    let note = h.state().plugin_browser.note.clone();
    assert!(note.contains("No plugins match"), "the hidden match is no longer counted: {note}");
}

/// Down walks the whole list, scrolling as it goes, in a window too short to show it all.
#[test]
fn down_reaches_the_last_line_of_a_list_longer_than_the_window() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = open(harness_sized(app(true), vec2(1600.0, 360.0)));
    let mut e = soundcraft_engine::Engine::default();
    let v = e.execute("plugins.list", &json!({})).unwrap();
    let mut all: Vec<(String, String)> = v["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["name"].as_str().unwrap_or_default().to_lowercase(), p["id"].as_str().unwrap_or_default().to_string()))
        .collect();
    all.sort();
    let last = all.last().unwrap().1.clone();
    press(&mut h, Key::ArrowDown);
    for _ in 0..all.len() {
        press(&mut h, Key::ArrowDown);
    }
    assert_eq!(h.state().plugin_browser.selected.as_deref(), Some(last.as_str()), "the selection follows the keyboard to the end");
    assert_eq!(focused(&h), Some(plugin_browser::line_id(&last, None)), "and so does egui's focus");
}

/// In the flyout of a column collapsed to icons too, where the layout never has the panel in front.
#[test]
fn escape_returns_to_the_search_in_a_collapsed_columns_flyout() {
    use craft_behavior::dock::{Action, Permissions};
    use soundcraft_ui_egui::{docking::Panel, plugin_slot};
    for (command, panel, icon, field) in [
        ("window.plugin_browser", Panel::PluginBrowser, "Plugin Browser", plugin_browser::search_id()),
        ("ui.plugin_slot", Panel::PluginSlot, "Insert Plugin", plugin_slot::search_id()),
    ] {
        let mut h = harness(app(true));
        h.state_mut().run(command, json!({})).unwrap();
        h.state_mut().plugin_browser.side = Side::All;
        h.run_steps(4);
        h.state_mut().ui.docking.apply(Action::set_iconic(panel, true), false, |_| Permissions::default()).unwrap();
        h.run_steps(4);
        h.get_by_role_and_label(egui::accesskit::Role::Button, icon).click();
        h.run_steps(8);
        h.ctx.memory_mut(|m| m.request_focus(field));
        h.run_steps(2);
        press(&mut h, Key::ArrowDown);
        assert!(focused(&h).is_some_and(|line| line != field), "{icon}: a line has the focus");
        press(&mut h, Key::Escape);
        assert_eq!(focused(&h), Some(field), "{icon}");
    }
}

/// A folder the CLAP host searches, empty when it was added, now holding a working plugin file and a broken one. The
/// caller holds [`crate::plugin_manager::scanning_hosts`]. `name` is the test's own: a plugin file another test loaded
/// can't be replaced.
fn folder_with_new_plugins(name: &str) {
    let fixture = crate::common::fixture_dir().join("vendor/Fixture.clap");
    let library = if cfg!(target_os = "macos") { fixture.join("Contents/MacOS/Fixture") } else { fixture };
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("browser-scan-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    soundcraft_clap_host::add_search_dir(&dir);
    std::fs::copy(library, dir.join("New.clap")).unwrap();
    std::fs::write(dir.join("Broken.clap"), b"not a plugin").unwrap();
}

/// Tab reaches Scan from the search, Enter runs it, and the open list takes in what it found: the search, the
/// selection and the keyboard stay, and the live region and the status line say what was found.
#[test]
fn a_scan_from_the_keyboard_refreshes_the_list_and_keeps_the_search() {
    let _hosts = crate::plugin_manager::scanning_hosts();
    folder_with_new_plugins("keyboard");
    let mut h = opened(true);
    // With VST3 off, the scan loads none of this machine's VST3 plugins.
    h.state_mut().engine.execute("plugins.set_format", &json!({"format": "vst3", "on": false})).unwrap();
    search(&mut h, "Fixture");
    let (selected, _) = unique_effect();
    h.state_mut().plugin_browser.selected = Some(selected.clone());
    press(&mut h, Key::Tab);
    assert!(h.get_by_label("Scan for new plugins").is_focused(), "the scan comes after the search");
    let reads = h.state().plugin_browser.lists_read();
    press(&mut h, Key::Enter);
    h.run_steps(4);
    let read = h.state_mut().engine.plugin_scan_status().last.expect("the scan ran");
    assert!(read.scanned > 0 && read.failures > 0, "it read both files: {read:?}");
    let browser = &h.state().plugin_browser;
    assert!(browser.lists_read() > reads, "the list was read again");
    assert_eq!((browser.search.as_str(), browser.selected.as_ref()), ("Fixture", Some(&selected)));
    assert!(h.get_by_label("Scan for new plugins").is_focused(), "the keyboard stays on the button");
    let status = h.state().ui.status.clone();
    assert!(status.contains(&format!("{} new", read.scanned)) && status.contains(&format!("{} files", read.failures)), "{status}");
    let read_out = h.query_all_by_label_contains(&status).filter(|n| n.accesskit_node().live() == egui::accesskit::Live::Polite).count();
    assert_eq!(read_out, 1, "and it is read out, once");
}

/// A scan that ends while the browser is closed is read out by the status line then, not by the browser when it opens.
#[test]
fn a_scan_that_ends_with_the_browser_closed_is_said_at_once() {
    let _hosts = crate::plugin_manager::scanning_hosts();
    folder_with_new_plugins("closed");
    let mut h = harness(app(true));
    // With VST3 off, the scan loads none of this machine's VST3 plugins.
    h.state_mut().engine.execute("plugins.set_format", &json!({"format": "vst3", "on": false})).unwrap();
    h.state_mut().engine.execute("plugins.scan", &json!({"background": true})).unwrap();
    h.run_steps(2);
    let status = h.state().ui.status.clone();
    assert!(status.contains("Scan finished"), "{status}");
    let said = |h: &Harness<'_, SoundApp>| {
        h.query_all_by_label_contains("Scan finished").filter(|n| n.accesskit_node().live() == egui::accesskit::Live::Polite).count()
    };
    assert_eq!(said(&h), 1, "read out with the browser closed");
    let mut h = open(h);
    search(&mut h, "Fixture");
    let note = h.state().plugin_browser.note.clone();
    assert!(!note.contains("Scan finished"), "the browser doesn't say it again: {note}");
}

/// A search typed as the scan ends adds its count to what the scan found, instead of taking its place.
#[test]
fn a_search_typed_as_the_scan_ends_keeps_its_result() {
    let _hosts = crate::plugin_manager::scanning_hosts();
    folder_with_new_plugins("typed");
    let mut h = opened(true);
    // With VST3 off, the scan loads none of this machine's VST3 plugins.
    h.state_mut().engine.execute("plugins.set_format", &json!({"format": "vst3", "on": false})).unwrap();
    assert_eq!(focused(&h), Some(plugin_browser::search_id()));
    h.state_mut().engine.execute("plugins.scan", &json!({"background": true})).unwrap();
    h.event(egui::Event::Text("Fixture".into()));
    h.step();
    let browser = &h.state().plugin_browser;
    assert_eq!(browser.search, "Fixture");
    assert!(browser.note.contains("Scan finished") && browser.note.contains("match"), "{}", browser.note);
}

/// A search that finds nothing offers the scan, one Down away, and gives the keyboard back once the list fills.
/// Favorites are the user's own marks, so no scan is offered for them.
#[test]
fn an_empty_list_offers_the_scan() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = opened(true);
    assert!(h.query_by_label("Scan for new").is_none(), "not while plugins are listed");
    search(&mut h, "zzzzqq");
    assert!(h.query_by_label_contains("Not seeing your plugin?").is_some());
    let none = |s: &egui::epaint::ClippedShape| matches!(&s.shape, egui::epaint::Shape::Text(t) if t.galley.job.text == "No plugins match.");
    assert_eq!(h.output().shapes.iter().filter(|s| none(s)).count(), 1, "said by the list, not drawn again above it");
    press(&mut h, Key::ArrowDown);
    assert!(h.get_by_label("Scan for new").is_focused(), "Down goes to the offer");
    press(&mut h, Key::Escape);
    assert_eq!(focused(&h), Some(plugin_browser::search_id()), "Escape returns to the search");
    press(&mut h, Key::ArrowDown);
    h.state_mut().plugin_browser.search.clear();
    h.run_steps(3);
    assert_eq!(focused(&h), Some(plugin_browser::search_id()), "the button is gone, so the search has the keyboard");
    h.state_mut().plugin_browser.side = Side::Favorites;
    h.run_steps(3);
    assert!(h.query_all_by_label("No plugins match.").next().is_some() && h.query_by_label("Scan for new").is_none());
}

#[test]
fn with_both_formats_off_the_browser_says_why_it_cant_scan() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = opened(true);
    for format in ["clap", "vst3"].into_iter().chain(cfg!(target_os = "macos").then_some("au")) {
        h.state_mut().engine.execute("plugins.set_format", &json!({"format": format, "on": false})).unwrap();
    }
    search(&mut h, "zzzzqq");
    assert!(h.get_by_label("Scan for new plugins").accesskit_node().is_disabled());
    assert!(h.query_by_label_contains("CLAP and VST3 are switched off").is_some(), "the reason is on screen");
    assert!(h.query_by_label("Scan for new").is_none(), "and the empty list doesn't offer what can't run");
}

/// The Plugin Manager button opens the window, and never closes one that is open already.
#[test]
fn the_manager_button_opens_the_plugin_manager_and_keeps_it_open() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = opened(true);
    for again in [false, true] {
        let reads = h.state().plugin_manager.lists_read();
        if again {
            h.state_mut().plugin_manager.note = "What it said".into();
        }
        h.get_by_label("Plugin Manager…").focus();
        h.run_steps(2);
        press(&mut h, Key::Enter);
        h.run_steps(3);
        assert!(h.state().ui.show_plugins);
        assert_eq!(focused(&h), Some(soundcraft_ui_egui::plugin_manager::search_id()), "with the keyboard in it");
        if again {
            let manager = &h.state().plugin_manager;
            assert_eq!((manager.note.as_str(), manager.lists_read()), ("What it said", reads), "and what it shows stays");
        }
    }
}
