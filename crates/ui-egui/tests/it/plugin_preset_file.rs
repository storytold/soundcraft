//! A hosted plugin's window loads a preset file from its More menu, by keyboard.

#[path = "../../../vst3-host/tests/common/fixture.rs"]
mod fixture;
#[path = "../../../vst3-host/tests/common/preset.rs"]
mod preset;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use egui::accesskit::Role;
use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

/// The VST3 fixture's class, and a preset file for it.
fn preset_file(dir: &std::path::Path) -> (String, std::path::PathBuf) {
    let class = {
        let _hosts = crate::plugin_manager::scanning_hosts();
        fixture::fixture_dir();
        soundcraft_vst3_host::scan().into_iter().find(|d| d.name == "Fixture Gain").unwrap().class_id
    };
    let file = dir.join("Quiet.vstpreset");
    std::fs::write(&file, preset::vst3_preset(&class, 0.125)).unwrap();
    (class, file)
}

/// Opens the plugin window's Save menu, or closes it: the topmost Save, as the menu has one of its own.
fn press_save(h: &mut Harness<'_, SoundApp>) {
    let saves = h.query_all_by_role_and_label(Role::Button, "Save");
    saves.min_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap().click();
    h.run_steps(3);
}

#[test]
fn the_more_menu_loads_a_preset_file_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (class, file) = preset_file(dir.path());
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    engine.execute("mix.insert", &json!({"track": "Vox", "slot": 0, "plugin": format!("vst3:{class}"), "params": {"7": 1.0}})).unwrap();
    let services =
        Services { pick_open: Some(Box::new(move |_, extensions| (extensions == ["vstpreset"]).then(|| file.clone()))), ..Services::default() };
    let mut app = SoundApp::new(engine, None, services);
    app.ui.window = MainWindow::Mix;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h.get_by_label("Insert A for Vox").click();
    h.run_steps(4);
    for control in ["More", "Load Preset File…"] {
        h.get_by_label(control).focus();
        h.run_steps(3);
        h.key_press_modifiers(Modifiers::NONE, Key::Enter);
        h.run_steps(4);
    }
    let insert = h.state().engine.session().tracks[0].mixer.inserts[0].clone().unwrap();
    assert_eq!((insert.preset.as_str(), insert.params["7"]), ("Quiet", 0.25));
    assert!(h.query_by_role_and_label(Role::Status, "Loaded preset Quiet").is_some(), "a screen reader hears it");
    assert!(h.get_by_label("More").is_focused(), "focus goes back to the menu's button");
}

/// A plugin's own editor, faked: open or not.
struct Editor(Arc<AtomicBool>);

impl soundcraft_dsp::PluginEditor for Editor {
    fn open(&mut self) -> Result<(), String> {
        self.0.store(true, Relaxed);
        Ok(())
    }
    fn close(&mut self) {
        self.0.store(false, Relaxed);
    }
    fn is_open(&self) -> bool {
        self.0.load(Relaxed)
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
}

/// Loads a preset into the first of two linked inserts and gives which editors are open afterwards. `then` runs
/// before the player takes the change.
fn editors_after_a_load(open: [bool; 2], window: bool, refused: bool, then: impl FnOnce(&mut SoundApp)) -> [bool; 2] {
    let dir = tempfile::tempdir().unwrap();
    let (class, file) = preset_file(dir.path());
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox", "count": 2})).unwrap();
    let ids = [0, 1].map(|i| engine.session().tracks[i].id);
    for id in ids {
        engine.execute("mix.insert", &json!({"track": id.0, "slot": 0, "plugin": format!("vst3:{class}")})).unwrap();
    }
    engine.execute("track.group", &json!({"tracks": ids.map(|t| t.0), "attributes": ["insert_a_controls"]})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    let give_player = |app: &mut SoundApp, open: [bool; 2]| {
        let (session, gens) = (Arc::new(app.engine.session().clone()), app.engine.state_generations());
        // No sound output. The computer's own can answer late: a new player, without the fake editors, then takes
        // this one's place.
        let (_, answered) = std::sync::mpsc::channel();
        let player = soundcraft_playback::Player::waiting_for_output(Arc::clone(&session), answered);
        player.update_session(session, gens);
        let flags = open.map(|o| Arc::new(AtomicBool::new(o)));
        for (id, flag) in ids.iter().zip(&flags) {
            player.set_editor(*id, 0, Box::new(Editor(flag.clone())));
            if refused {
                player.set_state_refused(*id, 0);
            }
        }
        app.set_player(Some(player));
        flags
    };
    if window {
        app.ui.plugin_windows.extend(ids.map(|id| (id, 0)));
    }
    give_player(&mut app, open);
    app.run("mix.load_plugin_preset", json!({"track": ids[0].0, "slot": 0, "path": file})).unwrap();
    then(&mut app);
    // The instances made for the preset, with fake editors in place of their own.
    let flags = give_player(&mut app, [false; 2]);
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    ctx.run_ui(egui::RawInput::default(), |ui| app.logic(ui.ctx())).textures_delta.clear();
    flags.map(|f| f.load(Relaxed))
}

#[test]
fn an_editor_open_when_a_preset_loads_opens_again_for_the_new_instance() {
    for window in [true, false] {
        for open in [[true, true], [true, false], [false, true]] {
            assert_eq!(editors_after_a_load(open, window, false, |_| ()), open, "in plugin windows: {window}");
        }
    }
}

#[test]
fn an_editor_stays_closed_when_its_slot_no_longer_has_the_preset() {
    for window in [true, false] {
        assert_eq!(editors_after_a_load([true; 2], window, true, |_| ()), [false; 2], "the new instances refused the preset");
        let replace = |app: &mut SoundApp| {
            app.run("mix.insert", json!({"track": app.engine.session().tracks[0].id.0, "slot": 0, "plugin": "chorus"})).unwrap();
        };
        assert_eq!(editors_after_a_load([true; 2], window, false, replace), [false, true], "another plugin took the slot");
    }
    let close = |app: &mut SoundApp| {
        let track = app.engine.session().tracks[0].id;
        app.run("window.plugin_close", json!({"track": track.0, "slot": 0})).unwrap();
    };
    assert_eq!(editors_after_a_load([true; 2], true, false, close), [false, true], "its window was closed");
}

/// Clicking into the name in the Presets menu leaves the menu open, so a second preset can have a name of its own
/// instead of taking the first one's place.
#[test]
fn a_preset_can_be_named_with_the_mouse() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    engine.execute("mix.insert", &json!({"track": "Vox", "slot": 0, "plugin": "trim"})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    app.preset_dir = Some(dir.path().to_path_buf());
    app.ui.window = MainWindow::Mix;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h.get_by_label("Insert A for Vox").click();
    h.run_steps(4);
    for name in ["Soft", "Loud"] {
        press_save(&mut h);
        h.get_by_label("Preset name").click();
        h.run_steps(3);
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.event(egui::Event::Text(name.into()));
        h.run_steps(2);
        let saves = h.query_all_by_role_and_label(Role::Button, "Save");
        saves.max_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap().click();
        h.run_steps(4);
        assert_eq!(h.state().engine.session().tracks[0].mixer.inserts[0].as_ref().unwrap().preset, name);
        assert!(h.query_by_label("Preset name").is_none(), "saving closes the menu");
    }
    h.get_by_label("Loud, Presets").click();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "Soft").is_some());
    h.get_by_role_and_label(Role::Button, "Soft").click();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "Soft").is_none(), "so does picking one");
    assert_eq!(h.state().engine.session().tracks[0].mixer.inserts[0].as_ref().unwrap().preset, "Soft");
}

/// Selects a clip in the Edit window, with Trim in the first insert, and presets kept in `dir`.
fn app_with_a_selected_clip(dir: &std::path::Path) -> SoundApp {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.preset_dir = Some(dir.to_path_buf());
    app.run("mix.insert", json!({"track": "Kick", "slot": 0, "plugin": "trim"})).unwrap();
    app.run("edit.select", json!({"tracks": ["Kick"], "start": 0, "end": 48_000 * 600})).unwrap();
    app
}

fn kick_clips(h: &Harness<'_, SoundApp>) -> usize {
    h.state().engine.session().track_by_name("Kick").and_then(|t| t.playlist()).map_or(0, |p| p.clips.len())
}

/// Selects what the focused field holds and types `name` over it, or clears it.
fn retype(h: &mut Harness<'_, SoundApp>, name: &str) {
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    if name.is_empty() {
        h.key_press(Key::Backspace);
    } else {
        h.event(egui::Event::Text(name.into()));
    }
    h.run_steps(3);
}

/// Enter saves the name typed in the Presets menu. A name that can't be saved keeps the menu and its field, so Delete
/// goes on editing the name and never reaches the clips selected behind it.
#[test]
fn enter_saves_a_presets_name_and_delete_stays_with_a_refused_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_a_selected_clip(dir.path());
    let track = app.engine.session().track_by_name("Kick").unwrap().id;
    app.ui.plugin_windows.push((track, 0));
    let mut h = crate::plugin_browser::harness(app);
    let clips = kick_clips(&h);
    assert!(clips > 0);
    let preset = |h: &Harness<'_, SoundApp>| h.state().engine.session().track(track).unwrap().mixer.inserts[0].as_ref().unwrap().preset.clone();
    let named = |h: &mut Harness<'_, SoundApp>, name: &str| {
        press_save(h);
        h.get_by_label("Preset name").click();
        h.run_steps(3);
        retype(h, name);
        h.key_press(Key::Enter);
        h.run_steps(4);
    };
    named(&mut h, "Soft");
    assert_eq!(preset(&h), "Soft");
    assert!(h.query_by_label("Preset name").is_none(), "Enter closes the menu as Save does");

    // A folder in the preset's place: the name can't be saved.
    let folder = std::fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap().path();
    std::fs::create_dir(folder.join("Taken.json")).unwrap();
    named(&mut h, "Taken");
    assert_eq!(preset(&h), "Soft");
    assert!(h.get_by_label("Preset name").is_focused(), "the field keeps the keys");
    h.key_press(Key::Delete);
    h.run_steps(3);
    assert_eq!(kick_clips(&h), clips, "the selected clips stay");
}

fn preset_list(dir: &std::path::Path) -> Harness<'static, SoundApp> {
    let folder = dir.join(soundcraft_ui_egui::preset_folder_name("trim"));
    std::fs::create_dir_all(&folder).unwrap();
    for name in ["Quiet", "Warm"] {
        std::fs::write(folder.join(format!("{name}.json")), br#"{"params":{}}"#).unwrap();
    }
    let mut app = app_with_a_selected_clip(dir);
    app.run("window.plugin_browser", json!({})).unwrap();
    app.plugin_browser.side = soundcraft_ui_egui::plugin_browser::Side::All;
    let mut h = crate::plugin_browser::harness(app);
    h.event(egui::Event::Text("trim".into()));
    h.run_steps(3);
    h.key_press(Key::ArrowDown);
    h.run_steps(4);
    h
}
#[test]
fn a_right_click_cannot_rename_the_neighboring_preset() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = preset_list(dir.path());
    let from = h.get_by_label("Quiet, preset").rect().center_bottom() - vec2(0., 0.5);
    let to = h.get_by_label("Warm, preset").rect().center_top() + vec2(0., 0.5);
    for (pos, pressed) in [(from, true), (to, false)] {
        h.event(egui::Event::PointerMoved(pos));
        h.step();
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run_steps(3);
    assert_eq!(h.get_by_label("New name").value().as_deref(), Some("Quiet"));
}

#[test]
fn shift_f10_on_a_focused_user_preset_opens_its_rename_and_delete_menu() {
    for (modifiers, key) in [(Modifiers::SHIFT, Key::F10), (Modifiers::NONE, Key::Menu)] {
        let dir = tempfile::tempdir().unwrap();
        let mut h = preset_list(dir.path());
        h.get_by_label("Quiet, preset").focus();
        h.run_steps(2);
        h.key_press_modifiers(modifiers, key);
        h.run_steps(3);
        assert_eq!(h.get_by_label("New name").value().as_deref(), Some("Quiet"), "{key:?} opens the focused preset's menu");
        assert!(h.query_by_label("Rename").is_some());
        assert!(h.query_by_label("Delete").is_some());
        retype(&mut h, "Still");
        h.key_press(Key::Enter);
        h.run_steps(4);
        assert!(h.query_by_label("Still, preset").is_some() && h.query_by_label("Quiet, preset").is_none(), "{key:?} menu can rename from keyboard");
    }
}

/// Closing a user preset's context menu with Escape gives keyboard focus back to that preset row.
#[test]
fn escape_in_a_user_presets_menu_returns_focus_to_the_preset_row() {
    for (modifiers, key) in [(Modifiers::SHIFT, Key::F10), (Modifiers::NONE, Key::Menu)] {
        let dir = tempfile::tempdir().unwrap();
        let mut h = preset_list(dir.path());
        h.get_by_label("Quiet, preset").focus();
        h.run_steps(2);
        h.key_press_modifiers(modifiers, key);
        h.run_steps(3);
        assert!(h.query_by_label("New name").is_some(), "{key:?} opens the preset menu");
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(h.query_by_label("New name").is_none(), "Escape closes the preset menu");
        assert!(h.get_by_label("Quiet, preset").is_focused(), "the preset row regains focus after {key:?} -> Escape");
    }
}

/// Clicking a row in a preset name field's right-click edit menu (Select All) runs without closing the
/// surrounding preset popup, even when the edit menu extends outside the popup's rect.
#[test]
fn clicking_select_all_in_a_preset_fields_menu_keeps_the_popup_open() {
    use egui::{Event, PointerButton};
    let dir = tempfile::tempdir().unwrap();
    let mut h = preset_list(dir.path());

    let right_click_select_all = |h: &mut Harness<'_, SoundApp>, field: &str, replacement: &str| {
        let field_rect = h.get_by_role_and_label(Role::TextInput, field).rect();
        let pos = field_rect.center();
        let popup_layer = h.ctx.layer_id_at(pos).expect("host popup layer under field");
        let popup_rect = h.ctx.memory(|m| m.area_rect(popup_layer.id)).expect("host popup area rect");
        h.event(Event::PointerMoved(pos));
        h.step();
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.run_steps(2);
        }
        let item_pos = h.get_by_role_and_label(Role::MenuItem, "Select All").rect().center();
        assert!(!popup_rect.contains(item_pos), "{field}: Select All at {item_pos:?} should lie outside the host popup {popup_rect:?}");
        h.event(Event::PointerMoved(item_pos));
        h.step();
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos: item_pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            h.step();
        }
        h.run_steps(4);
        assert!(h.query_by_role_and_label(Role::TextInput, field).is_some(), "{field}: clicking Select All kept its popup open");
        h.event(Event::Text(replacement.into()));
        h.run_steps(3);
        assert_eq!(
            h.get_by_role_and_label(Role::TextInput, field).value().as_deref(),
            Some(replacement),
            "{field}: typing after Select All replaced the text"
        );
    };

    // 1) Plugin Browser user preset context menu ("New name").
    h.get_by_label("Quiet, preset").click_secondary();
    h.run_steps(3);
    right_click_select_all(&mut h, "New name", "Bright");
    h.key_press(Key::Escape);
    h.run_steps(3);
    if h.query_by_role_and_label(Role::TextInput, "New name").is_some() {
        h.key_press(Key::Escape);
        h.run_steps(3);
    }

    // 2) Plugin Browser "Save current" menu ("Preset name").
    h.get_by_label("Save current").click();
    h.run_steps(3);
    right_click_select_all(&mut h, "Preset name", "Warmth");
    h.key_press(Key::Escape);
    h.run_steps(3);
    if h.query_by_role_and_label(Role::TextInput, "Preset name").is_some() {
        h.key_press(Key::Escape);
        h.run_steps(3);
    }

    // 3) Plugin window "Presets" menu ("Preset name").
    let track = h.state().engine.session().track_by_name("Kick").unwrap().id;
    h.state_mut().ui.plugin_windows.push((track, 0));
    h.run_steps(4);
    press_save(&mut h);
    right_click_select_all(&mut h, "Preset name", "Crisp");
    h.key_press(Key::Escape);
    h.run_steps(3);
    if h.query_by_role_and_label(Role::TextInput, "Preset name").is_some() {
        h.key_press(Key::Escape);
        h.run_steps(3);
    }

    // 4) Plugin Manager "Add folder…" menu ("Folder to scan").
    h.state_mut().run("window.plugins", json!({})).unwrap();
    h.run_steps(4);
    h.get_by_label("Add folder…").click();
    h.run_steps(3);
    h.event(Event::Text("/tmp/old".into()));
    h.run_steps(2);
    right_click_select_all(&mut h, "Folder to scan", "/tmp/new");
}

/// Right-clicks the text input `field` to open Craft's edit menu.
fn open_fields_edit_menu(h: &mut Harness<'_, SoundApp>, field: &str) {
    use egui::{Event, PointerButton};
    let pos = h.get_by_role_and_label(Role::TextInput, field).rect().center();
    h.event(Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
    assert!(h.query_by_role_and_label(Role::MenuItem, "Select All").is_some(), "{field}: edit menu opened");
}

/// Pressing ArrowDown to `Select All` and then Enter in a field's right-click edit menu opened over an
/// egui popup activates Select All, closes the edit menu, keeps the surrounding popup open, and returns
/// focus to the field so typing replaces the selected text.
#[test]
fn down_and_enter_in_a_preset_fields_edit_menu_runs_select_all_and_keeps_popup_open() {
    use egui::Event;
    let dir = tempfile::tempdir().unwrap();
    let mut h = preset_list(dir.path());

    let down_enter_select_all = |h: &mut Harness<'_, SoundApp>, field: &str, replacement: &str| {
        open_fields_edit_menu(h, field);
        let mut focused = false;
        for _ in 0..16 {
            if h.get_by_role_and_label(Role::MenuItem, "Select All").is_focused() {
                focused = true;
                break;
            }
            h.key_press(Key::ArrowDown);
            h.run_steps(2);
        }
        assert!(focused, "{field}: ArrowDown should reach Select All");
        h.key_press(Key::Enter);
        h.run_steps(4);
        assert!(h.query_by_role_and_label(Role::MenuItem, "Select All").is_none(), "{field}: Enter closed the edit menu");
        assert!(h.query_by_role_and_label(Role::TextInput, field).is_some(), "{field}: surrounding popup stayed open");
        assert!(h.get_by_role_and_label(Role::TextInput, field).is_focused(), "{field}: focus returned to the text field");
        h.event(Event::Text(replacement.into()));
        h.run_steps(3);
        assert_eq!(
            h.get_by_role_and_label(Role::TextInput, field).value().as_deref(),
            Some(replacement),
            "{field}: typing after Down+Enter on Select All replaced the entire text"
        );
    };

    // 1) Plugin Browser user preset context menu ("New name").
    h.get_by_label("Quiet, preset").click_secondary();
    h.run_steps(3);
    down_enter_select_all(&mut h, "New name", "Bright");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::TextInput, "New name").is_none());

    // 2) Plugin Browser "Save current" menu ("Preset name").
    h.get_by_label("Save current").click();
    h.run_steps(3);
    down_enter_select_all(&mut h, "Preset name", "Warmth");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::TextInput, "Preset name").is_none());

    // 3) Plugin window "Presets" menu ("Preset name").
    let track = h.state().engine.session().track_by_name("Kick").unwrap().id;
    h.state_mut().ui.plugin_windows.push((track, 0));
    h.run_steps(4);
    press_save(&mut h);
    down_enter_select_all(&mut h, "Preset name", "Crisp");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::TextInput, "Preset name").is_none());

    // 4) Plugin Manager "Add folder…" menu ("Folder to scan").
    h.state_mut().run("window.plugins", json!({})).unwrap();
    h.run_steps(4);
    h.get_by_label("Add folder…").click();
    h.run_steps(3);
    h.event(Event::Text("/tmp/old".into()));
    h.run_steps(2);
    down_enter_select_all(&mut h, "Folder to scan", "/tmp/new");
}

/// Pressing Escape while a field's right-click edit menu is open over a preset popup closes only the
/// edit menu, keeping the popup open and the typed name intact; a second Escape closes the popup.
#[test]
fn escape_closes_only_the_edit_menu_and_keeps_typed_preset_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = preset_list(dir.path());

    let check_two_escapes = |h: &mut Harness<'_, SoundApp>, field: &str, typed: &str| {
        h.get_by_role_and_label(Role::TextInput, field).click();
        h.run_steps(3);
        retype(h, typed);
        assert_eq!(h.get_by_role_and_label(Role::TextInput, field).value().as_deref(), Some(typed));
        open_fields_edit_menu(h, field);

        // First Escape closes only the edit menu; the popup and typed name remain intact.
        h.key_press(Key::Escape);
        h.run_steps(4);
        assert!(h.query_by_role_and_label(Role::MenuItem, "Select All").is_none(), "{field}: 1st Escape closed the edit menu");
        assert!(h.query_by_role_and_label(Role::TextInput, field).is_some(), "{field}: 1st Escape kept the popup open");
        assert_eq!(h.get_by_role_and_label(Role::TextInput, field).value().as_deref(), Some(typed), "{field}: 1st Escape kept the typed name");
        assert!(h.get_by_role_and_label(Role::TextInput, field).is_focused(), "{field}: 1st Escape returned focus to the field");

        // Second Escape closes the surrounding popup.
        h.key_press(Key::Escape);
        h.run_steps(4);
        assert!(h.query_by_role_and_label(Role::TextInput, field).is_none(), "{field}: 2nd Escape closed the popup");
    };

    // 1) Plugin Browser user preset context menu ("New name").
    h.get_by_label("Quiet, preset").click_secondary();
    h.run_steps(3);
    check_two_escapes(&mut h, "New name", "DraftRename");

    // 2) Plugin Browser "Save current" menu ("Preset name").
    h.get_by_label("Save current").click();
    h.run_steps(3);
    check_two_escapes(&mut h, "Preset name", "DraftSave");

    // 3) Plugin window "Presets" menu ("Preset name").
    let track = h.state().engine.session().track_by_name("Kick").unwrap().id;
    h.state_mut().ui.plugin_windows.push((track, 0));
    h.run_steps(4);
    press_save(&mut h);
    check_two_escapes(&mut h, "Preset name", "DraftWindowSave");

    // 4) Plugin Manager "Add folder…" menu ("Folder to scan").
    h.state_mut().run("window.plugins", json!({})).unwrap();
    h.run_steps(4);
    h.get_by_label("Add folder…").click();
    h.run_steps(3);
    check_two_escapes(&mut h, "Folder to scan", "/tmp/draft-folder");
}
#[test]
fn long_press_opens_the_menu_of_the_held_preset() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = preset_list(dir.path());
    let pos = h.get_by_label("Quiet, preset").rect().center();
    h.event(egui::Event::PointerMoved(pos));
    h.step();
    h.input_mut().events.extend([
        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
        egui::Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(1), phase: egui::TouchPhase::Start, pos, force: None },
    ]);
    h.step();
    let held = h.ctx.input(|i| i.time) + 2.;
    h.input_mut().time = Some(held);
    h.run_steps(4);
    assert_eq!(h.get_by_label("New name").value().as_deref(), Some("Quiet"));
}

/// The Plugin Browser's two name fields: Enter does what the button beside them does, an emptied name stays empty, and
/// a menu left without saving or renaming starts over when it opens again.
#[test]
fn the_browsers_preset_names_start_over_and_take_enter() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_a_selected_clip(dir.path());
    app.run("window.plugin_browser", json!({})).unwrap();
    app.plugin_browser.side = soundcraft_ui_egui::plugin_browser::Side::All;
    let mut h = crate::plugin_browser::harness(app);
    let clips = kick_clips(&h);
    h.event(egui::Event::Text("trim".into()));
    h.run_steps(3);
    h.key_press(Key::ArrowDown);
    h.run_steps(4);
    let value = |h: &Harness<'_, SoundApp>, field: &str| h.get_by_label(field).value().unwrap_or_default();
    let reach = |h: &mut Harness<'_, SoundApp>, field: &str| {
        h.get_by_label(field).click();
        h.run_steps(3);
    };

    h.get_by_label("Save current").click();
    h.run_steps(3);
    let offered = value(&h, "Preset name");
    assert!(!offered.is_empty());
    reach(&mut h, "Preset name");
    retype(&mut h, "");
    assert_eq!(value(&h, "Preset name"), "", "an emptied name stays empty");
    retype(&mut h, "Given up");
    h.get_by_label("Save current").click();
    h.run_steps(3);
    assert!(h.query_by_label("Preset name").is_none());
    h.get_by_label("Save current").click();
    h.run_steps(3);
    assert_eq!(value(&h, "Preset name"), offered, "the name given up doesn't come back");
    reach(&mut h, "Preset name");
    retype(&mut h, "Soft");
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert!(h.query_by_label("Preset name").is_none(), "Enter saves and closes");

    h.get_by_label("Soft, preset").click_secondary();
    h.run_steps(3);
    reach(&mut h, "New name");
    retype(&mut h, "Given up");
    h.key_press(Key::Escape);
    h.run_steps(3);
    if h.query_by_label("New name").is_some() {
        h.key_press(Key::Escape);
        h.run_steps(3);
    }
    assert!(h.query_by_label("New name").is_none());
    h.get_by_label("Soft, preset").click_secondary();
    h.run_steps(3);
    assert_eq!(value(&h, "New name"), "Soft", "the rename given up doesn't come back");
    reach(&mut h, "New name");
    retype(&mut h, "Softer");
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert!(h.query_by_label("Softer, preset").is_some() && h.query_by_label("Soft, preset").is_none(), "Enter renames");
    assert_eq!(kick_clips(&h), clips);
}

/// Opened from its button with Enter, a menu with a name has the keys in the name too. The same Enter, still held down,
/// saves nothing.
#[test]
fn a_name_can_be_typed_at_once_in_a_menu_opened_with_enter() {
    for button in ["Save", "Save current"] {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_a_selected_clip(dir.path());
        if button == "Save" {
            let track = app.engine.session().track_by_name("Kick").unwrap().id;
            app.ui.plugin_windows.push((track, 0));
        } else {
            app.run("window.plugin_browser", json!({})).unwrap();
            app.plugin_browser.side = soundcraft_ui_egui::plugin_browser::Side::All;
        }
        let mut h = crate::plugin_browser::harness(app);
        if button == "Save current" {
            h.event(egui::Event::Text("trim".into()));
            h.run_steps(3);
            h.key_press(Key::ArrowDown);
            h.run_steps(4);
        }
        h.get_by_label(button).focus();
        h.run_steps(3);
        let enter = |pressed| egui::Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        // Pressed again without a release: how a key held down arrives.
        for _ in 0..4 {
            h.event(enter(true));
            h.run_steps(2);
        }
        h.event(enter(false));
        h.run_steps(2);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "{button}: the held Enter saves nothing");
        assert!(h.get_by_label("Preset name").is_focused(), "{button}: the name has the keys");
        retype(&mut h, "Soft");
        h.key_press(Key::Tab);
        h.run_steps(3);
        assert!(!h.get_by_label("Preset name").is_focused(), "{button}: Tab goes on to the other items");
        h.get_by_label("Preset name").focus();
        h.run_steps(3);
        h.key_press(Key::Enter);
        h.run_steps(4);
        assert!(h.query_by_label("Preset name").is_none(), "{button}: Enter saves");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "{button}");
    }
}

/// A name the Plugin Browser can't save or rename to leaves its menu open with the keys in the field, so Delete never
/// reaches the clips selected behind it, and another name can be typed at once.
#[test]
fn a_refused_name_keeps_the_browsers_menu_open() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_a_selected_clip(dir.path());
    app.run("window.plugin_browser", json!({})).unwrap();
    app.plugin_browser.side = soundcraft_ui_egui::plugin_browser::Side::All;
    let mut h = crate::plugin_browser::harness(app);
    let clips = kick_clips(&h);
    h.event(egui::Event::Text("trim".into()));
    h.run_steps(3);
    h.key_press(Key::ArrowDown);
    h.run_steps(4);
    let enter_name = |h: &mut Harness<'_, SoundApp>, field: &str, name: &str| {
        h.get_by_label(field).click();
        h.run_steps(3);
        retype(h, name);
        h.key_press(Key::Enter);
        h.run_steps(4);
    };
    h.get_by_label("Save current").click();
    h.run_steps(3);
    enter_name(&mut h, "Preset name", "Soft");
    assert!(h.query_by_label("Preset name").is_none(), "a name that is taken closes the menu");
    // A folder in the preset's place: neither saving nor renaming can use the name.
    let folder = std::fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap().path();
    std::fs::create_dir(folder.join("Taken.json")).unwrap();

    h.get_by_label("Save current").click();
    h.run_steps(3);
    let refused = |h: &mut Harness<'_, SoundApp>, field: &str| {
        enter_name(h, field, "Taken");
        assert!(h.get_by_label(field).is_focused(), "{field} keeps the keys");
        assert_eq!(h.get_by_label(field).value().as_deref(), Some("Taken"), "{field} keeps the name");
        h.key_press(Key::Delete);
        h.run_steps(3);
        assert_eq!(kick_clips(h), clips, "the selected clips stay");
    };
    refused(&mut h, "Preset name");
    enter_name(&mut h, "Preset name", "Free");
    assert!(h.query_by_label("Preset name").is_none() && h.query_by_label("Free, preset").is_some());

    h.get_by_label("Soft, preset").click_secondary();
    h.run_steps(3);
    refused(&mut h, "New name");
    enter_name(&mut h, "New name", "Softer");
    assert!(h.query_by_label("New name").is_none() && h.query_by_label("Softer, preset").is_some());
}

/// A name given up in a plugin window's Presets menu doesn't come back, not for this plugin and not for the next one
/// in its slot.
#[test]
fn a_plugin_windows_given_up_name_does_not_come_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_a_selected_clip(dir.path());
    let track = app.engine.session().track_by_name("Kick").unwrap().id;
    app.ui.plugin_windows.push((track, 0));
    let mut h = crate::plugin_browser::harness(app);
    let press = |h: &mut Harness<'_, SoundApp>, label: &str| {
        h.get_by_label(label).click();
        h.run_steps(3);
    };
    let name = |h: &Harness<'_, SoundApp>| h.get_by_label("Preset name").value().unwrap_or_default();
    press_save(&mut h);
    let offered = name(&h);
    press(&mut h, "Preset name");
    retype(&mut h, "Given up");
    assert_eq!(name(&h), "Given up");
    press_save(&mut h);
    assert!(h.query_by_label("Preset name").is_none());
    press_save(&mut h);
    assert_eq!(name(&h), offered);

    press(&mut h, "Preset name");
    retype(&mut h, "Mine");
    h.key_press(Key::Enter);
    h.run_steps(4);
    h.state_mut().run("mix.insert", json!({"track": "Kick", "slot": 0, "plugin": "eq_7band"})).unwrap();
    h.run_steps(4);
    press_save(&mut h);
    assert!(name(&h) != "Mine" && name(&h) != offered, "another plugin offers its own: {}", name(&h));
}

/// Delete pressed while a menu with a name field is open edits the name, also before the field was clicked and after a
/// click beside the menu's items. With nothing typed there is no name to save or rename to.
#[test]
fn an_open_name_menu_has_the_keys_and_wants_a_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_a_selected_clip(dir.path());
    app.run("window.plugin_browser", json!({})).unwrap();
    app.plugin_browser.side = soundcraft_ui_egui::plugin_browser::Side::All;
    let mut h = crate::plugin_browser::harness(app);
    let clips = kick_clips(&h);
    h.event(egui::Event::Text("trim".into()));
    h.run_steps(3);
    h.key_press(Key::ArrowDown);
    h.run_steps(4);
    let keys_stay = |h: &mut Harness<'_, SoundApp>, field: &str| {
        h.key_press(Key::Delete);
        h.run_steps(3);
        assert_eq!(kick_clips(h), clips, "{field}: just opened");
        let below = h.get_by_label(field).rect().center_bottom() + vec2(0.0, 1.5);
        h.hover_at(below);
        h.drag_at(below);
        h.drop_at(below);
        h.run_steps(3);
        h.key_press(Key::Delete);
        h.run_steps(3);
        assert_eq!(kick_clips(h), clips, "{field}: after a click beside it");
        for nothing in ["", " . "] {
            retype(h, nothing);
            h.key_press(Key::Enter);
            h.run_steps(4);
            assert!(h.get_by_label(field).is_focused(), "{field} waits for a name");
        }
    };
    h.get_by_label("Save current").click();
    h.run_steps(3);
    keys_stay(&mut h, "Preset name");
    assert!(h.query_by_label("untitled, preset").is_none());
    retype(&mut h, "Soft");
    h.key_press(Key::Enter);
    h.run_steps(4);
    h.get_by_label("Soft, preset").click_secondary();
    h.run_steps(3);
    keys_stay(&mut h, "New name");
    assert!(h.query_by_label("Soft, preset").is_some() && h.query_by_label("untitled, preset").is_none());
}

/// The Captured Amp's window says that it has no amp, loads one by keyboard, and names it.
#[test]
fn the_captured_amps_window_loads_an_amp_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Old Combo.nam");
    let amp = r#"{"version":"0.5.4","architecture":"Linear","config":{"receptive_field":1,"bias":false},"weights":[1.0],"sample_rate":48000}"#;
    std::fs::write(&file, amp).unwrap();
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    engine.execute("mix.insert", &json!({"track": "Vox", "slot": 0, "plugin": "captured_amp"})).unwrap();
    let services = Services { pick_open: Some(Box::new(move |_, extensions| (extensions == ["nam"]).then(|| file.clone()))), ..Services::default() };
    let mut app = SoundApp::new(engine, None, services);
    app.ui.window = MainWindow::Mix;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h.get_by_label("Insert A for Vox").click();
    h.run_steps(4);
    assert!(h.query_by_label("No amp file: the track passes unchanged").is_some());
    h.get_by_label("Load Amp File…").focus();
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::NONE, Key::Enter);
    h.run_steps(4);
    assert!(h.query_by_label("No amp file: the track passes unchanged").is_none());
    assert!(h.query_by_role_and_label(Role::Status, "Loaded preset Old Combo").is_some(), "a screen reader hears it");
    assert!(h.get_by_label("Load Amp File…").is_focused(), "the window stays open");
}

/// Opening a plugin window's Presets menu with Enter focuses `Preset name`; Shift+Tab moves focus up to the
/// preset row above it, Tab moves forward to `Save`, and while Craft's edit menu is open above the popup
/// Shift+Tab stays away from the underlying popup rows.
#[test]
fn shift_tab_leaves_preset_name_for_the_row_above() {
    let dir = tempfile::tempdir().unwrap();
    // A window too narrow for Save on its header has the name in the menu of presets.
    let folder = dir.path().join(soundcraft_ui_egui::preset_folder_name("eq_1band"));
    std::fs::create_dir_all(&folder).unwrap();
    for name in ["Quiet", "Warm"] {
        std::fs::write(folder.join(format!("{name}.json")), br#"{"params":{}}"#).unwrap();
    }
    let mut h = preset_list(dir.path());
    let track = h.state().engine.session().track_by_name("Kick").unwrap().id;
    h.state_mut().run("mix.insert", json!({"track": "Kick", "slot": 1, "plugin": "eq_1band"})).unwrap();
    h.state_mut().ui.plugin_windows = vec![(track, 1)];
    h.run_steps(4);

    // Open Presets with Enter: focus starts in `Preset name`, right below `Warm` (the last user preset row).
    h.get_by_label("Factory Default, Presets").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert!(h.get_by_role_and_label(Role::TextInput, "Preset name").is_focused(), "focus starts in Preset name");

    // Shift+Tab moves focus to the row directly above `Preset name` (`Warm`), then up to `Quiet`, then `Factory Default`.
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Button, "Warm").is_focused(), "Shift+Tab leaves Preset name for the row above it");

    // Tab moves back down to `Preset name`, and another Tab moves forward to `Save`.
    h.key_press(Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::TextInput, "Preset name").is_focused(), "Tab returns to Preset name");
    h.key_press(Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Button, "Save").is_focused(), "Tab moves forward to Save");

    // Shift+Tab from `Save` returns to `Preset name`, and once more reaches `Warm` again.
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::TextInput, "Preset name").is_focused());
    // While Craft's edit menu is open on `Preset name`, Shift+Tab does not jump behind it to `Warm`.
    open_fields_edit_menu(&mut h, "Preset name");
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(3);
    assert!(!h.get_by_role_and_label(Role::Button, "Warm").is_focused(), "Shift+Tab does not reach behind an open edit menu");
    h.key_press(Key::Escape);
    h.run_steps(3);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::TextInput, "Preset name").is_none());

    // Also verify Shift+Tab / Tab in Plugin Browser's Rename popup ("New name" -> "Rename" / "Delete").
    h.state_mut().ui.plugin_windows.clear();
    h.run_steps(4);
    h.get_by_label("Quiet, preset").click_secondary();
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::TextInput, "New name").is_focused());
    h.key_press(Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Button, "Rename").is_focused());
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::TextInput, "New name").is_focused());
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Button, "Delete").is_focused(), "Shift+Tab wraps from first field to Delete");
    h.key_press(Key::Escape);
    h.run_steps(3);

    // Plugin Browser "Save current" menu ("Preset name" <-> "Save").
    h.get_by_label("Save current").click();
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::TextInput, "Preset name").is_focused());
    h.key_press(Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Button, "Save").is_focused());
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::TextInput, "Preset name").is_focused());
    h.key_press(Key::Escape);
    h.run_steps(3);

    // Plugin Manager "Add folder…" menu ("Folder to scan" <-> "Add for CLAP" / "Add for VST3").
    h.state_mut().run("window.plugins", json!({})).unwrap();
    h.run_steps(4);
    h.get_by_label("Add folder…").click();
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::TextInput, "Folder to scan").is_focused());
    h.event(egui::Event::Text("/tmp/plugins".into()));
    h.run_steps(2);
    h.key_press(Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Button, "Add for CLAP").is_focused());
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::TextInput, "Folder to scan").is_focused());
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Button, "Add for VST3").is_focused());
}
