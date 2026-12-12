//! The Plugins window, driven by keyboard: search, move down the list, insert, mark, and the messages it shows.
use egui::{Event, Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, plugin_browser};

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

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.key_press(key);
    h.run_steps(2);
}

/// An app with one audio track, selected, and the Plugins window open.
fn opened(select: bool) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let t = app.run("track.new", json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap_or(1);
    if select {
        app.run("edit.select", json!({"tracks": [t], "start": 0, "end": 48_000})).unwrap();
    } else {
        app.run("edit.select", json!({"tracks": [], "start": 0, "end": 0})).unwrap();
    }
    let mut h = harness(app);
    h.state_mut().run("window.plugins", json!({})).unwrap();
    h.run_steps(4);
    h
}

/// The engine's own list of effects, in the order the window shows them.
fn effects() -> Vec<(String, String)> {
    let mut e = soundcraft_engine::Engine::default();
    let v = e.execute("plugins.list", &json!({"kind": "effect"})).unwrap();
    v["plugins"].as_array().unwrap().iter().map(|p| (p["id"].as_str().unwrap().to_string(), p["name"].as_str().unwrap().to_string())).collect()
}

fn focused(h: &Harness<'_, SoundApp>) -> Option<egui::Id> {
    h.ctx.memory(|m| m.focused())
}

#[test]
fn the_window_opens_with_the_search_field_focused() {
    let h = opened(true);
    assert_eq!(focused(&h), Some(plugin_browser::search_id()), "typing filters at once");
}

#[test]
fn enter_on_a_highlighted_effect_inserts_it_on_the_selected_track() {
    let mut h = opened(true);
    let (id, name) = effects()[0].clone();
    h.event(Event::Text(name.clone()));
    h.run_steps(3);
    press(&mut h, Key::ArrowDown);
    assert_eq!(focused(&h), Some(plugin_browser::row_id(&id)), "Down from the search moves focus to the first match");
    press(&mut h, Key::Enter);
    let s = h.state().engine.session();
    let track = s.tracks.iter().find(|t| t.name == "Voice").unwrap();
    assert!(track.mixer.inserts.iter().flatten().any(|i| i.plugin == id), "{name} was inserted on the selected track");
}

#[test]
fn arrow_keys_move_focus_down_and_up_the_list_and_escape_returns_to_search() {
    let mut h = opened(true);
    h.state_mut().plugin_browser.filters.kind = Some("effect".into());
    h.run_steps(3);
    let list = effects();
    assert!(list.len() >= 3);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::ArrowDown);
    assert_eq!(focused(&h), Some(plugin_browser::row_id(&list[1].0)), "the second row has egui's focus, not just a highlight");
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::ArrowUp);
    assert_eq!(focused(&h), Some(plugin_browser::row_id(&list[1].0)));
    press(&mut h, Key::Escape);
    assert_eq!(focused(&h), Some(plugin_browser::search_id()), "Escape goes back to the search field");
}

#[test]
fn f_marks_the_focused_plugin_a_favorite_and_its_name_says_so() {
    let mut h = opened(true);
    h.state_mut().plugin_browser.filters.kind = Some("effect".into());
    h.run_steps(3);
    let list = effects();
    let (id, name) = list[2].clone();
    for _ in 0..3 {
        press(&mut h, Key::ArrowDown);
    }
    assert_eq!(focused(&h), Some(plugin_browser::row_id(&id)));
    press(&mut h, Key::F);
    let v = h.state_mut().engine.execute("plugins.list", &json!({"favorites": true})).unwrap();
    assert_eq!(v["plugins"][0]["id"], json!(id), "the engine has the mark, so an agent sees it too");
    let prefix = format!("{name}, ");
    let row = h.get_by_label_contains(&prefix);
    let label = row.accesskit_node().label().unwrap_or_default();
    assert!(label.starts_with(&name) && label.contains("favorite"), "the row's name starts with the plugin and states the mark: {label}");
    assert_eq!(focused(&h), Some(plugin_browser::row_id(&id)), "focus stays on the plugin as it moves to the top");
}

#[test]
fn h_hides_the_focused_plugin_and_show_hidden_brings_it_back() {
    let mut h = opened(true);
    h.state_mut().plugin_browser.filters.kind = Some("effect".into());
    h.run_steps(3);
    let (id, name) = effects()[0].clone();
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::H);
    assert!(h.query_by_label_contains(&format!("{name}, ")).is_none(), "a hidden plugin leaves the list");
    h.state_mut().plugin_browser.filters.hidden = true;
    h.run_steps(3);
    assert!(h.query_by_label_contains(&format!("{name}, ")).is_some(), "Show hidden lists it again");
    let v = h.state_mut().engine.execute("plugins.list", &json!({"hidden": true})).unwrap();
    assert_eq!(v["plugins"][0]["id"], json!(id));
}

#[test]
fn insert_with_no_selected_track_says_why_instead_of_failing_quietly() {
    let mut h = opened(false);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Enter);
    let s = h.state().engine.session();
    assert!(s.tracks.iter().all(|t| t.mixer.inserts.iter().all(Option::is_none)), "nothing was inserted");
    assert!(h.state().plugin_browser.note.contains("nothing is selected"), "the window says why: {}", h.state().plugin_browser.note);
    assert!(h.query_by_label_contains("nothing is selected").is_some(), "and the reason is on screen, in the live region");
}

#[test]
fn the_list_is_read_once_not_every_frame() {
    let mut h = opened(true);
    let before = h.state().plugin_browser.lists_read();
    h.run_steps(20);
    assert_eq!(h.state().plugin_browser.lists_read(), before, "an idle window doesn't ask the engine again");
    h.state_mut().plugin_browser.filters.search = "eq".into();
    h.run_steps(3);
    assert!(h.state().plugin_browser.lists_read() > before, "a new search reads the list again");
}

#[test]
fn engine_warnings_show_in_the_window_and_the_status_line() {
    let dir = std::env::temp_dir().join(format!("sc-plugin-window-warn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugins.json"), b"{ not json").unwrap();
    let mut engine = soundcraft_engine::Engine::default();
    engine.set_settings_dir(&dir);
    let mut h = harness(SoundApp::new(engine, None, Services::default()));
    h.state_mut().run("window.plugins", json!({})).unwrap();
    h.run_steps(4);
    assert!(h.state().ui.status.contains("plugin favorites not read"), "{}", h.state().ui.status);
    assert!(h.state().plugin_browser.note.contains("plugin favorites not read"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_list_is_one_tab_stop() {
    let mut h = opened(true);
    let first = effects_and_instruments_first(&mut h);
    // The last control before the list.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Scan for Plugins").focus();
    h.run_steps(2);
    press(&mut h, Key::Tab);
    assert_eq!(focused(&h), Some(plugin_browser::row_id(&first)), "Tab from the filters lands on the list's first row");
    press(&mut h, Key::Tab);
    let rows: Vec<egui::Id> = h.state().plugin_browser.row_ids();
    assert!(focused(&h).is_none_or(|f| !rows.contains(&f)), "a second Tab leaves the list instead of walking every row");
}

/// The first plugin the window lists with no filter.
fn effects_and_instruments_first(h: &mut Harness<'_, SoundApp>) -> String {
    let v = h.state_mut().engine.execute("plugins.list", &json!({})).unwrap();
    v["plugins"][0]["id"].as_str().unwrap().to_string()
}

#[test]
fn enter_in_the_search_moves_into_the_list_and_inserts_nothing() {
    let mut h = opened(true);
    h.state_mut().plugin_browser.filters.kind = Some("effect".into());
    h.run_steps(3);
    let (id, _) = effects()[0].clone();
    press(&mut h, Key::Enter);
    let inserted = |h: &Harness<'_, SoundApp>| {
        let s = h.state().engine.session();
        s.tracks.iter().find(|t| t.name == "Voice").unwrap().mixer.inserts.iter().flatten().count()
    };
    assert_eq!(inserted(&h), 0, "Enter in the search field inserts nothing");
    assert_eq!(focused(&h), Some(plugin_browser::row_id(&id)), "it moves focus to the first result");
    press(&mut h, Key::Enter);
    assert_eq!(inserted(&h), 1, "Enter on the row inserts it");
}

#[test]
fn a_mark_that_could_not_be_saved_says_why_in_the_live_region() {
    // A settings folder that can't be made: its path runs through a file.
    let base = std::env::temp_dir().join(format!("soundcraft-browser-unsaved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("a-file"), b"").unwrap();
    let mut h = opened(true);
    h.state_mut().engine.set_settings_dir(&base.join("a-file").join("settings"));
    h.state_mut().plugin_browser.filters.kind = Some("effect".into());
    h.run_steps(3);
    let (_, name) = effects()[0].clone();
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::F);
    let note = h.state().plugin_browser.note.clone();
    assert!(note.starts_with(&name) && note.contains("for this session only"), "{note}");
    assert!(note.contains("not saved"), "the engine's reason is in the same announcement: {note}");
    assert!(h.query_by_label_contains("for this session only").is_some(), "and it is on screen");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn the_highlighted_row_is_selected_for_screen_readers_not_toggled() {
    let mut h = opened(true);
    h.state_mut().plugin_browser.filters.kind = Some("effect".into());
    h.run_steps(3);
    let list = effects();
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::ArrowDown);
    let node = |h: &Harness<'_, SoundApp>, name: &str| {
        let label = format!("{name}, ");
        let n = h.get_by_label_contains(&label);
        let n = n.accesskit_node();
        (n.is_selected(), n.toggled())
    };
    assert_eq!(node(&h, &list[1].1), (Some(true), None), "the highlighted option is selected");
    assert_eq!(node(&h, &list[0].1), (Some(false), None), "the others are not");
}

#[test]
fn scan_for_plugins_is_a_named_button_in_the_tab_order() {
    let h = opened(true);
    let button = h.get_by_role_and_label(egui::accesskit::Role::Button, "Scan for Plugins");
    assert!(button.accesskit_node().data().supports_action(egui::accesskit::Action::Focus), "reachable by keyboard");
}

#[test]
fn tab_into_a_scrolled_list_lands_on_a_row_in_view_not_the_hidden_highlight() {
    let mut h = opened(true);
    let first = effects_and_instruments_first(&mut h);
    // Highlight the first row, go back to the search, then scroll the list well past it.
    press(&mut h, Key::ArrowDown);
    assert_eq!(focused(&h), Some(plugin_browser::row_id(&first)));
    press(&mut h, Key::Escape);
    let list = h.get_by_role_and_label(egui::accesskit::Role::ListBox, "Plugins").accesskit_node().bounding_box().unwrap();
    let over = egui::pos2(((list.x0 + list.x1) / 2.0) as f32, ((list.y0 + list.y1) / 2.0) as f32);
    h.event(Event::PointerMoved(over));
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -400.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    });
    h.run_steps(6);
    assert_eq!(h.state().plugin_browser.highlighted.as_deref(), Some(first.as_str()), "the highlight stays on the first row");
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Scan for Plugins").focus();
    h.run_steps(2);
    press(&mut h, Key::Tab);
    let at = focused(&h).expect("a row has focus");
    assert!(h.state().plugin_browser.row_ids().contains(&at), "Tab still enters the list");
    assert_ne!(at, plugin_browser::row_id(&first), "not the highlighted row scrolled out of view");
    // The row Tab reached is inside the list's visible area.
    let row = h.ctx.read_response(at).expect("the focused row was drawn").rect;
    let list = h.get_by_role_and_label(egui::accesskit::Role::ListBox, "Plugins").accesskit_node().bounding_box().unwrap();
    assert!(row.top() >= list.y0 as f32 - 0.5 && row.bottom() <= list.y1 as f32 + 0.5, "{row:?} is inside {list:?}");
}

#[test]
fn a_mark_changed_meanwhile_by_an_agent_is_announced_as_the_engine_left_it() {
    let mut h = opened(true);
    h.state_mut().plugin_browser.filters.kind = Some("effect".into());
    h.run_steps(3);
    let (id, name) = effects()[0].clone();
    press(&mut h, Key::ArrowDown);
    assert_eq!(focused(&h), Some(plugin_browser::row_id(&id)));
    // An agent marks it while the window still shows it unmarked.
    h.state_mut().engine.execute("plugins.set_favorite", &json!({"plugin": id, "value": true})).unwrap();
    press(&mut h, Key::F);
    let note = h.state().plugin_browser.note.clone();
    assert!(note.starts_with(&format!("{name} is no longer a favorite")), "F toggled the agent's mark off, and says so: {note}");
}
