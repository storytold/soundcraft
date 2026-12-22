use egui::vec2;
use egui_kittest::Harness;
use serde_json::json;
use soundcraft_ui_egui::preferences::PreferencesPage;
use soundcraft_ui_egui::{Services, SoundApp, menus};

fn demo_app() -> SoundApp {
    SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default())
}

fn harness() -> Harness<'static, SoundApp> {
    Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        demo_app(),
    )
}

/// A screen reader says the name of the input that has the keyboard, so every input of every window has one.
#[test]
fn every_input_of_every_window_has_a_name() {
    let mut unnamed = Vec::new();
    // One harness for all of them: setting one up takes longer than drawing the window.
    let mut h = harness();
    for (id, ..) in menus::UI_COMMANDS.iter().filter(|c| c.0.starts_with("window.") || c.0.starts_with("ui.")) {
        *h.state_mut() = demo_app();
        let _ = h.state_mut().run(id, json!({}));
        h.run_steps(2);
        unnamed.extend(h.unnamed_widgets().into_iter().map(|w| format!("{id}: {w}")));
    }
    *h.state_mut() = demo_app();
    h.state_mut().ui.show_preferences = true;
    for page in PreferencesPage::ALL {
        h.state_mut().ui.preferences_page = page;
        h.run_steps(2);
        unnamed.extend(h.unnamed_widgets().into_iter().map(|w| format!("Preferences, {page:?}: {w}")));
    }
    assert!(unnamed.is_empty(), "{}", unnamed.join("\n"));
}
