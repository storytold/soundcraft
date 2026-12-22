//! Window Configurations: each saved configuration has a close button named after what it does, which a screen reader
//! reports as enabled, and Enter on the focused one removes that configuration only.
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use soundcraft_ui_egui::{Services, SoundApp};

/// The app with the Window Configurations window open and three saved configurations.
fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.ui.configurations = ["A", "B", "C"].iter().map(|n| ((*n).to_string(), serde_json::Value::Null)).collect();
    app.ui.show_configurations = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    h
}

fn names(h: &Harness<'_, SoundApp>) -> Vec<String> {
    h.state().ui.configurations.iter().map(|(n, _)| n.clone()).collect()
}

#[test]
fn enter_on_a_focused_remove_button_removes_that_configuration() {
    let mut h = harness();
    let buttons: Vec<_> = h.get_all_by_role_and_label(Role::Button, "Remove configuration").collect();
    assert_eq!(buttons.len(), 3, "one remove button per configuration");
    assert!(buttons.iter().all(|b| !b.accesskit_node().is_disabled()), "a screen reader hears the buttons as enabled");
    buttons[1].focus();
    h.run_steps(2);
    assert!(h.get_all_by_role_and_label(Role::Button, "Remove configuration").nth(1).is_some_and(|b| b.accesskit_node().is_focused()));
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(names(&h), ["A", "C"], "Enter removes the focused configuration only");
    assert_eq!(h.get_all_by_role_and_label(Role::Button, "Remove configuration").count(), 2);
}
