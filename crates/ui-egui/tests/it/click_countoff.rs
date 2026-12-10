//! Setup > Click/Countoff... opens Click/Countoff Options (#1898), and double-clicking Click or
//! Count Off opens it too (#1139).

use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp, menus};

fn app() -> SoundApp {
    SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default())
}

fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    // The default 0.25 s/frame would space two clicks further apart than egui's double-click
    // window; a small step keeps them inside it.
    Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_step_dt(0.01)
        .with_size(vec2(1600.0, 1000.0))
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        )
}

#[test]
fn setup_click_countoff_opens_the_options_dialog_with_the_current_values() {
    let mut app = app();
    app.run("setup.click_countoff", json!({"countoff_bars": 4, "volume_db": -12.0})).unwrap();
    menus::invoke_menu(&mut app, "setup.click_countoff", "Setup > Click/Countoff...");
    assert_eq!(app.dialogs.open_name(), Some("click_countoff"));
    let Some(Dialog::ClickCountoff(f)) = app.dialogs.open else { panic!("Click/Countoff Options did not open") };
    assert_eq!(f.countoff_bars, 4);
    assert_eq!(f.volume_db, -12.0);
}

#[test]
fn ok_applies_the_dialog_and_cancel_leaves_the_session_alone() {
    let mut app = app();
    menus::invoke_menu(&mut app, "setup.click_countoff", "Setup > Click/Countoff...");
    let mut h = harness(app);
    h.run_steps(3);
    let Some(Dialog::ClickCountoff(f)) = &mut h.state_mut().dialogs.open else { panic!("Click/Countoff Options did not open") };
    f.countoff_bars = 8;
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(2);
    let e = &h.state().engine.session().edit;
    assert_eq!(e.countoff_bars, 8);
    // Fields the dialog did not change keep the session's values.
    assert_eq!(e.value("click.volume_db", 0.0), -6.0);

    menus::invoke_menu(h.state_mut(), "setup.click_countoff", "Setup > Click/Countoff...");
    h.run_steps(2);
    let Some(Dialog::ClickCountoff(f)) = &mut h.state_mut().dialogs.open else { panic!("Click/Countoff Options did not reopen") };
    f.countoff_bars = 2;
    h.get_by_role_and_label(Role::Button, "Cancel").click();
    h.run_steps(2);
    assert!(h.state().dialogs.open_name().is_none());
    assert_eq!(h.state().engine.session().edit.countoff_bars, 8, "Cancel must not apply the dialog");
}

#[test]
fn double_clicking_count_off_in_the_transport_window_opens_the_dialog_without_toggling() {
    let mut app = app();
    app.ui.show_transport = true;
    app.engine.session_mut().edit.flags.insert("view.transport.midi_controls".to_string());
    let mut h = harness(app);
    h.run_steps(3);
    let center = h.get_by_label("Count Off").rect().center();
    for _ in 0..2 {
        h.event(Event::PointerButton { pos: center, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.event(Event::PointerButton { pos: center, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), Some("click_countoff"));
    assert!(!h.state().engine.session().edit.countoff, "a double-click must not toggle Count Off");
}
