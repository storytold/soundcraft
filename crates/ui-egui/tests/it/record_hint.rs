//! Record with nothing to record on explains itself at the Record buttons.

use egui::{accesskit::Role, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn record_in_an_empty_session_shows_why_at_both_record_buttons() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.ui.show_transport = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    assert_eq!(h.query_all_by_label_contains("Nothing to record on").count(), 0);
    // The Transport window's: the toolbar's Record has the same name.
    h.get_by_label("Transport controls").get_by_label("Record Ready (record at once: F12 or Ctrl+Space)").click();
    h.run_steps(3);
    assert!(!h.state().engine.transport.recording && !h.state().record_ready(), "no Record Ready with nothing to record on");
    let reason = h.state().ui.status.as_str();
    assert!(reason.starts_with("Nothing to record on"));
    let tooltips = h.query_all_by_role(Role::Tooltip).filter(|tooltip| tooltip.query_all_by_label(reason).count() == 1).count();
    assert_eq!(tooltips, 2, "the toolbar and the Transport window each have a tooltip");
    assert_eq!(h.query_all_by_label(reason).count(), 3, "the Edit status adds a separate readable copy");
}
