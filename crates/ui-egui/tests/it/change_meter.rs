use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, menus};

const CHANGE_METER: &str = "Event > Time Operations > Change Meter...";

fn opening_meter(app: &SoundApp) -> (u32, u32) {
    let meter = app.engine.session().tempo.meter_at_tick(0);
    (meter.numerator, meter.denominator)
}

fn open_change_meter(h: &mut Harness<'_, SoundApp>) {
    let command = menus::command_for_path(CHANGE_METER, &menus::ui_aliases()).unwrap();
    menus::invoke_menu(h.state_mut(), &command, CHANGE_METER);
    h.run_steps(3);
}

#[test]
fn change_meter_menu_preserves_the_session_until_apply() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("event.meter", json!({"numerator": 3, "denominator": 4, "at": 0})).unwrap();
    assert!(!app.ui.show_time_ops, "the parameterized automation command still applies directly");
    let history = app.engine.undo_history();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);

    menus::invoke_menu(h.state_mut(), "window.time_ops", "Event > Time Operations > Time Operations Window");
    h.run_steps(3);
    assert!(h.query_by_label("Time (seconds)").is_some(), "the general window still opens in Insert mode");

    open_change_meter(&mut h);
    assert_eq!(opening_meter(h.state()), (3, 4));
    assert_eq!(h.state().engine.undo_history(), history);
    let numerator = h.get_by_label("Meter numerator");
    assert_eq!(numerator.accesskit_node().numeric_value(), Some(3.0));
    numerator.set_value_accesskit(2.0);
    h.run_steps(2);
    assert_eq!(h.get_by_label("Meter numerator").accesskit_node().numeric_value(), Some(2.0));
    assert_eq!(opening_meter(h.state()), (3, 4));

    h.get_by_role_and_label(Role::Button, "Close window").click();
    h.run_steps(3);
    assert!(!h.state().ui.show_time_ops);
    assert_eq!(opening_meter(h.state()), (3, 4));
    assert_eq!(h.state().engine.undo_history(), history);

    open_change_meter(&mut h);
    let numerator = h.get_by_label("Meter numerator");
    assert_eq!(numerator.accesskit_node().numeric_value(), Some(3.0), "reopening replaces the discarded input");
    numerator.set_value_accesskit(2.0);
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Apply").click();
    h.run_steps(3);
    assert_eq!(opening_meter(h.state()), (2, 4));
    assert_eq!(h.state().engine.undo_history().len(), history.len() + 1);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(opening_meter(h.state()), (3, 4));
}
