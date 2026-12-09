use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

/// Issue #1311: I/O Setup offers the LFE low-pass once the main output has an LFE channel, and
/// choosing a corner sets the session's setting.
#[test]
fn io_setup_sets_the_lfe_low_pass_on_a_surround_main_output() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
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
    assert_eq!(h.query_all_by_label("LFE low-pass").count(), 0, "a stereo main output has no LFE to filter");
    h.state_mut().run("setup.main_format", json!({"format": "5.1"})).unwrap();
    h.run_steps(3);
    h.get_by_role_and_label(Role::ComboBox, "LFE low-pass").click();
    h.run_steps(3);
    h.get_by_label("120 Hz").click();
    h.run_steps(3);
    assert_eq!(soundcraft_mix::lfe_lowpass_hz(h.state().engine.session()), 120.0);
}
