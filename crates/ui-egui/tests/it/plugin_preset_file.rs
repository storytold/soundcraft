//! A hosted plugin's window loads a preset file from its Presets menu, by keyboard.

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

#[test]
fn the_presets_menu_loads_a_preset_file_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (class, file) = preset_file(dir.path());
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    engine.execute("mix.insert", &json!({"track": "Vox", "slot": 0, "plugin": format!("vst3:{class}")})).unwrap();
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
    for control in ["Presets v", "Load Preset File…"] {
        h.get_by_label(control).focus();
        h.run_steps(3);
        h.key_press_modifiers(Modifiers::NONE, Key::Enter);
        h.run_steps(4);
    }
    let insert = h.state().engine.session().tracks[0].mixer.inserts[0].clone().unwrap();
    assert_eq!((insert.preset.as_str(), insert.params["7"]), ("Quiet", 0.25));
    assert!(h.query_by_role_and_label(Role::Status, "Loaded preset Quiet").is_some(), "a screen reader hears it");
    assert!(h.get_by_label("Presets v").is_focused(), "focus goes back to the menu's button");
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
        let player = soundcraft_playback::Player::with_generations(session, gens, &Default::default());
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
        h.get_by_label("Presets v").click();
        h.run_steps(3);
        h.get_by_label("Preset name").click();
        h.run_steps(3);
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.event(egui::Event::Text(name.into()));
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, "Save").click();
        h.run_steps(4);
        assert_eq!(h.state().engine.session().tracks[0].mixer.inserts[0].as_ref().unwrap().preset, name);
        assert!(h.query_by_label("Preset name").is_none(), "saving closes the menu");
    }
    h.get_by_label("Presets v").click();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "Soft").is_some());
    h.get_by_role_and_label(Role::Button, "Loud").click();
    h.run_steps(3);
    assert!(h.query_by_label("Preset name").is_none(), "so does picking one");
}
