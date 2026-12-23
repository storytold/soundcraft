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

#[test]
fn an_editor_open_when_a_preset_loads_opens_again_for_the_new_instance() {
    let dir = tempfile::tempdir().unwrap();
    let (class, file) = preset_file(dir.path());
    for (window, open) in [(true, true), (false, true), (true, false)] {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
        engine.execute("mix.insert", &json!({"track": "Vox", "slot": 0, "plugin": format!("vst3:{class}")})).unwrap();
        let mut app = SoundApp::new(engine, None, Services::default());
        let vox = app.engine.session().tracks[0].id;
        let give_player = |app: &mut SoundApp, open: bool| {
            let (session, gens) = (Arc::new(app.engine.session().clone()), app.engine.state_generations());
            let player = soundcraft_playback::Player::with_generations(session, gens, &Default::default());
            let flag = Arc::new(AtomicBool::new(open));
            player.set_editor(vox, 0, Box::new(Editor(flag.clone())));
            app.set_player(Some(player));
            flag
        };
        if window {
            app.ui.plugin_windows.push((vox, 0));
        }
        give_player(&mut app, open);
        app.run("mix.load_plugin_preset", json!({"track": "Vox", "slot": 0, "path": file})).unwrap();
        // The instance made for the preset, with a fake editor in place of its own.
        let reopened = give_player(&mut app, false);
        let ctx = egui::Context::default();
        soundcraft_ui_egui::framework::install_headless(&ctx);
        ctx.run_ui(egui::RawInput::default(), |ui| app.logic(ui.ctx())).textures_delta.clear();
        assert_eq!(reopened.load(Relaxed), open, "in a plugin window: {window}, open before: {open}");
    }
}
