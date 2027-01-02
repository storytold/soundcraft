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

#[test]
fn recalling_a_window_configuration_keeps_appearance_preferences() {
    let mut h = harness();
    h.get_by_role_and_label(Role::Button, "New Configuration…").click();
    h.run_steps(2);
    let saved = h.state().ui.configurations.last().unwrap().1.clone();
    let app = h.state_mut();
    app.run("ui.theme.adjust", serde_json::json!({"setting": "custom_appearance", "value": true})).unwrap();
    app.run("ui.theme.adjust", serde_json::json!({"setting": "selection_strength", "value": 42})).unwrap();
    app.ui.pin_appearance = true;
    app.ui.track_tint = 0.25;
    app.run("ui.theme.adjust", serde_json::json!({"setting": "folder_indentation_and_spacing", "value": false})).unwrap();
    let current = serde_json::to_value(&app.ui).unwrap();
    soundcraft_ui_egui::panels::windows::recall_configuration(app, &saved).unwrap();
    let restored = serde_json::to_value(&app.ui).unwrap();
    for key in ["waveform_appearance", "theme_adjustments", "pin_appearance", "track_tint"] {
        assert_ne!(saved[key], current[key], "{key} changed after saving");
        assert_eq!(restored[key], current[key], "{key} survives recall");
    }
}
