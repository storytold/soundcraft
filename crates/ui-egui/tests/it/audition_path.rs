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
    assert!(h.state_mut().engine.undo());
    assert_eq!(audition_path(&h), None, "the first choice too");
    h.run_steps(2);
    let combo = h.get_by_role_and_label(Role::ComboBox, "Audition Path");
    assert_eq!(combo.accesskit_node().value().as_deref(), Some("Default (Out 1-2)"), "and the selector follows");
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

/// No Output is listed first. Choosing it, and deleting the chosen path (which sets it), are said,
/// and a preview then says it isn't heard.
#[test]
fn no_output_is_chosen_set_by_deleting_the_path_and_said_when_previewing() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("setup.io", json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
    // A path a session file calls "None": those words mean No Output, so it isn't listed.
    let none = soundcraft_model::OutputPath { name: " None".into(), first_channel: 4, format: soundcraft_model::ChannelFormat::Stereo };
    app.engine.session_mut().outputs.push(none);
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
    let entries: Vec<String> = h.query_all_by_role(Role::Button).filter_map(|n| n.accesskit_node().label()).collect();
    let at = |label: &str| entries.iter().position(|e| e == label);
    assert!(at("No Output").is_some() && at("No Output") < at("Default (Out 1-2)"), "No Output first: {entries:?}");
    assert!(!entries.iter().any(|e| e.trim_start().starts_with("None")), "{entries:?}");
    h.get_by_role_and_label(Role::Button, "No Output").click();
    h.run_steps(3);
    let off = |h: &Harness<'_, SoundApp>| soundcraft_mix::audition_off(h.state().engine.session());
    assert!(off(&h));
    assert_eq!(h.get_by_role_and_label(Role::ComboBox, "Audition Path").accesskit_node().value().as_deref(), Some("No Output"));
    assert!(h.state_mut().engine.undo());
    h.run_steps(2);
    assert!(!off(&h));
    // Phones chosen, then deleted in the window.
    h.state_mut().run("setup.audition_path", json!({"path": "Phones"})).unwrap();
    h.run_steps(2);
    h.get_by_label("Delete output Phones").click();
    h.run_steps(3);
    assert!(off(&h), "deleting the chosen path sets No Output");
    assert!(h.state().ui.status.contains("No Output"), "and says so: {}", h.state().ui.status);
}
