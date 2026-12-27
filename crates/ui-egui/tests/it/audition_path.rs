use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

fn audition_path(h: &Harness<'_, SoundApp>) -> Option<String> {
    soundcraft_mix::audition_path(h.state().engine.session()).map(|(_, path)| path.name.clone())
}

/// Setup › I/O chooses where previews of files play: Default (the main path, named there) or any
/// output path, one undo step each.
#[test]
fn io_setup_chooses_the_audition_path() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("setup.io", json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
    app.run("window.io_setup", json!({})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    let combo = h.get_by_role_and_label(Role::ComboBox, "Audition Path");
    assert_eq!(combo.accesskit_node().value().as_deref(), Some("Default (Out 1-2)"), "the main path by default");
    combo.click();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "Out 1-2").is_none(), "the main path is listed once, as Default");
    h.get_by_role_and_label(Role::Button, "Phones").click();
    h.run_steps(3);
    assert_eq!(audition_path(&h).as_deref(), Some("Phones"));
    h.get_by_role_and_label(Role::ComboBox, "Audition Path").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Default (Out 1-2)").click();
    h.run_steps(3);
    assert_eq!(audition_path(&h), None);
    assert!(h.state_mut().engine.undo());
    assert_eq!(audition_path(&h).as_deref(), Some("Phones"), "each choice is a step");
}

/// A path beyond the device is named "(Unavailable)" in the list and in the selector's value, as
/// a track's output selector names it, so a screen reader says so.
#[test]
fn a_path_beyond_the_device_is_named_unavailable() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("setup.io", json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
    let session = std::sync::Arc::new(app.engine.session().clone());
    app.set_player(Some(soundcraft_playback::Player::new(session)));
    app.player_mut().unwrap().device_channels = 2;
    app.run("window.io_setup", json!({})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h.get_by_role_and_label(Role::ComboBox, "Audition Path").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Phones (Unavailable)").click();
    h.run_steps(3);
    assert_eq!(audition_path(&h).as_deref(), Some("Phones"), "it can still be chosen, for another device");
    let combo = h.get_by_role_and_label(Role::ComboBox, "Audition Path");
    assert_eq!(combo.accesskit_node().value().as_deref(), Some("Phones (Unavailable)"));
}
