use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_model::Route;
use soundcraft_ui_egui::{Services, SoundApp};

fn proof_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("CRAFT_UI_SUITE_SHOTS").map(std::path::PathBuf::from)
}

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Vox"})).unwrap();
    app.run("track.new", json!({"name": "Keys", "kind": "instrument"})).unwrap();
    app.run("edit.select", json!({"tracks": ["Vox"], "exact": true})).unwrap();
    app.run("window.track_inspector", json!({"value": true})).unwrap();
    let builder = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 900.0));
    let builder = if proof_dir().is_some() { builder.wgpu() } else { builder };
    let mut h = builder.build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    h.input_mut().max_texture_side = Some(8192);
    h.run_steps(4);
    h
}

fn select(h: &mut Harness<'_, SoundApp>, track: &str) {
    h.state_mut().run("edit.select", json!({"tracks": [track], "exact": true})).unwrap();
    h.run_steps(3);
}

fn track(h: &Harness<'_, SoundApp>, name: &str) -> soundcraft_model::Track {
    h.state().engine.session().track_by_name(name).cloned().unwrap()
}

#[test]
fn the_track_inspector_follows_the_first_selected_track() {
    let mut h = harness();
    assert!(h.query_by_label_contains("Track Inspector").is_some());
    assert!(h.query_by_label_contains("Input for Vox").is_some());
    assert!(h.query_by_label_contains("Input for Keys").is_none());

    select(&mut h, "Keys");
    assert!(h.query_by_label_contains("Input for Keys").is_some());
    assert!(h.query_by_label_contains("Input for Vox").is_none());
    assert!(h.query_by_label_contains("Instrument for Keys").is_some());
    assert!(h.query_by_label_contains("Insert A for Keys").is_some());
    assert!(h.query_by_label_contains("Send A for Keys").is_some());

    if let Some(directory) = proof_dir() {
        std::fs::create_dir_all(&directory).unwrap();
        h.render().unwrap().save(directory.join("track-inspector.png")).unwrap();
    }
}

#[test]
fn the_track_inspector_changes_the_inspected_track_through_commands() {
    let mut h = harness();
    select(&mut h, "Keys");

    h.get_by_role_and_label(Role::CheckBox, "Mute for Keys").click();
    h.run_steps(2);
    assert!(track(&h, "Keys").mixer.mute);
    assert!(!track(&h, "Vox").mixer.mute);

    h.get_by_label_contains("Output for Keys").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "no output").click();
    h.run_steps(2);
    assert_eq!(track(&h, "Keys").mixer.output, Route::None);
    assert_ne!(track(&h, "Vox").mixer.output, Route::None);
}

#[test]
fn hide_floating_closes_the_track_inspector() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("window.track_inspector", json!({"value": true})).unwrap();
    assert!(app.ui.show_track_inspector);

    app.run("window.hide_floating", json!({})).unwrap();
    assert!(!app.ui.show_track_inspector);
}
