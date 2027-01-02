//! Input Quantize in the Edit toolbar: a key that switches it, and a menu with its grid, strength and swing.

use egui::accesskit::{Role, Toggled};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::NodeT, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, menus};

type AppHarness = Harness<'static, SoundApp>;

/// The toolbar's key: what it shows leads its name.
const KEY: &str = "IQ, Input Quantize";
const SWITCH: &str = "Quantize MIDI as it is recorded";

fn harness(width: f32) -> AppHarness {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(width, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(5);
    h
}

fn on(h: &AppHarness) -> bool {
    h.state().engine.session().edit.flag("midi.input_quantize")
}

fn value(h: &AppHarness, name: &str) -> f64 {
    h.state().engine.session().edit.value(&format!("midi.input_quantize.{name}"), -1.0)
}

fn press(h: &mut AppHarness, key: Key) {
    h.key_press_modifiers(Modifiers::NONE, key);
    h.run_steps(4);
}

fn focused(h: &AppHarness) -> Option<String> {
    h.query_by(|n| n.is_focused()).and_then(|n| n.accesskit_node().label())
}

/// Tab until the control whose name starts with `name` has the focus.
fn tab_to(h: &mut AppHarness, name: &str) {
    let mut seen = vec![];
    for _ in 0..300 {
        let now = focused(h).unwrap_or_default();
        if now.starts_with(name) {
            return;
        }
        seen.push(now);
        press(h, Key::Tab);
    }
    panic!("Tab never reached {name}: {seen:?}");
}

fn click(h: &mut AppHarness, name: &str) {
    let at = h.get_by_label(name).rect().center();
    click_at(h, at);
}

fn click_at(h: &mut AppHarness, at: egui::Pos2) {
    h.hover_at(at);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(4);
}

/// The grid the toolbar's key says it uses.
fn key_grid(h: &AppHarness) -> Option<String> {
    h.get_by_role_and_label(Role::Button, KEY).accesskit_node().description()
}

/// Right-clicks the toolbar's key.
fn open_settings(h: &mut AppHarness) {
    let at = h.get_by_role_and_label(Role::Button, KEY).rect().center();
    h.hover_at(at);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(4);
}

fn shift_f10(h: &mut AppHarness) {
    h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    h.run_steps(4);
}

#[test]
fn the_toolbar_key_switches_input_quantize_and_says_so() {
    let mut h = harness(2000.0);
    let toggled = |h: &AppHarness| h.get_by_role_and_label(Role::Button, KEY).accesskit_node().toggled();
    assert_eq!((on(&h), toggled(&h)), (false, Some(Toggled::False)));
    click(&mut h, KEY);
    assert_eq!((on(&h), toggled(&h)), (true, Some(Toggled::True)));
    click(&mut h, KEY);
    assert!(!on(&h));
}

#[test]
fn the_menu_sets_the_grid_and_stays_open_until_a_click_outside() {
    let mut h = harness(2000.0);
    open_settings(&mut h);
    click(&mut h, SWITCH);
    assert!(on(&h));
    // The list of grids is a popup on top of the menu: picking from it closes only the list.
    let list = h.get_by(|n| n.role() == Role::ComboBox && n.value().as_deref() == Some("1/16")).rect().center();
    click_at(&mut h, list);
    click(&mut h, "1/8t");
    assert!(key_grid(&h).as_deref() == Some("1/8t"), "the toolbar shows the grid that was picked");
    assert!(h.query_by_label("1/64").is_none(), "the list is closed");
    assert!(h.query_by_label(SWITCH).is_some(), "the menu is still open");
    // And recording uses it: a third of a quarter note.
    assert_eq!(value(&h, "grid_ticks") as i64, soundcraft_time::TICKS_PER_QUARTER / 3);

    click_at(&mut h, egui::pos2(1000.0, 700.0));
    assert!(h.query_by_label(SWITCH).is_none(), "a click elsewhere closes the menu");
}

#[test]
fn the_keyboard_alone_switches_it_and_changes_every_setting() {
    let mut h = harness(2000.0);
    tab_to(&mut h, KEY);
    press(&mut h, Key::Enter);
    assert!(on(&h), "Enter on the key");
    shift_f10(&mut h);
    assert_eq!(focused(&h).as_deref(), Some(SWITCH), "the menu opens on its first control");
    press(&mut h, Key::Space);
    assert!(!on(&h), "Space on the switch");
    tab_to(&mut h, "Strength %");
    press(&mut h, Key::ArrowLeft);
    assert!((0.0..100.0).contains(&value(&h, "strength")), "strength {}", value(&h, "strength"));
    tab_to(&mut h, "Swing %");
    press(&mut h, Key::ArrowRight);
    assert!(value(&h, "swing") > 0.0, "swing {}", value(&h, "swing"));
    press(&mut h, Key::Escape);
    assert!(h.query_by_label(SWITCH).is_none(), "Escape closes the menu");
    assert_eq!(focused(&h).as_deref(), Some(KEY), "and the focus goes back to the toolbar");
}

#[test]
fn the_menu_bar_opens_the_same_settings_in_a_window() {
    let mut h = harness(1300.0);
    menus::invoke_menu(h.state_mut(), "event.input_quantize", "Event > MIDI Operations > Input Quantize...");
    h.run_steps(4);
    click(&mut h, SWITCH);
    assert!(on(&h));
    // An agent's call to the command still just runs it.
    h.state_mut().ui.show_input_quantize = false;
    h.state_mut().run("event.input_quantize", json!({"grid": 100})).unwrap();
    h.run_steps(4);
    assert!(h.query_by_label(SWITCH).is_none());
    assert!(key_grid(&h).as_deref() == Some("100 ticks"), "a grid that isn't in the list is shown in ticks");
}

#[test]
fn escape_closes_the_grid_list_then_the_menu_wherever_the_focus_is() {
    let mut h = harness(2000.0);
    tab_to(&mut h, KEY);
    shift_f10(&mut h);
    press(&mut h, Key::Tab);
    press(&mut h, Key::Enter);
    assert!(h.query_by_label("1/64").is_some(), "Enter opens the list");
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Escape);
    assert!(h.query_by_label("1/64").is_none(), "Escape closes the list");
    assert!(h.query_by_label(SWITCH).is_some(), "and only the list");
    let list = h.query_by(|n| n.is_focused()).map(|n| n.accesskit_node().role());
    assert_eq!(list, Some(Role::ComboBox), "the focus goes back to its button");
    press(&mut h, Key::Escape);
    assert!(h.query_by_label(SWITCH).is_none());

    // With nothing focused, as after typing a value and pressing Enter.
    shift_f10(&mut h);
    let focus = h.ctx.memory(|m| m.focused()).expect("the menu has the focus");
    h.ctx.memory_mut(|m| m.surrender_focus(focus));
    h.run_steps(3);
    press(&mut h, Key::Escape);
    assert!(h.query_by_label(SWITCH).is_none(), "Escape closes the menu without a focus too");
}

#[test]
fn a_dialog_or_the_mix_window_closes_the_menu() {
    let mut h = harness(2000.0);
    // Strip Silence floats beside the session, so it is no reason to close the menu.
    h.state_mut().dialogs.open =
        Some(soundcraft_ui_egui::dialogs::Dialog::StripSilence { threshold: -40.0, min_ms: 100.0, pre_ms: 0.0, post_ms: 0.0 });
    h.run_steps(4);
    open_settings(&mut h);
    assert!(h.query_by_label(SWITCH).is_some());
    h.state_mut().dialogs.open = None;
    h.state_mut().ui.show_preferences = true;
    h.run_steps(4);
    assert!(h.query_by_label(SWITCH).is_none());
    press(&mut h, Key::Escape);
    assert!(!h.state().ui.show_preferences, "one Escape is enough for the dialog");

    open_settings(&mut h);
    assert!(h.query_by_label(SWITCH).is_some());
    let edit = h.state().ui.window;
    h.state_mut().ui.window = soundcraft_ui_egui::MainWindow::Mix;
    h.run_steps(4);
    h.state_mut().ui.window = edit;
    h.run_steps(4);
    assert!(h.query_by_label(SWITCH).is_none(), "it doesn't come back by itself");
}

#[test]
fn opening_the_settings_changes_nothing() {
    let mut h = harness(2000.0);
    h.state_mut().run("event.input_quantize", json!({"strength": 33.4})).unwrap();
    open_settings(&mut h);
    assert!(h.query_by_label(SWITCH).is_some());
    assert_eq!(value(&h, "strength"), 33.4);
}

#[test]
fn escape_closes_only_the_menu_when_a_floating_window_is_open() {
    let mut h = harness(2000.0);
    h.state_mut().ui.show_transport = true;
    h.run_steps(4);
    open_settings(&mut h);
    assert!(h.query_by_label(SWITCH).is_some());
    press(&mut h, Key::Escape);
    assert!(h.query_by_label(SWITCH).is_none(), "Escape closes the menu");
    assert!(h.state().ui.show_transport, "and not the window behind it");
    press(&mut h, Key::Escape);
    assert!(!h.state().ui.show_transport, "the next one closes the window");
}

#[test]
fn escape_closes_the_settings_window_before_the_window_behind_it() {
    let mut h = harness(2000.0);
    h.state_mut().ui.show_transport = true;
    h.run_steps(4);
    menus::invoke_menu(h.state_mut(), "event.input_quantize", "Event > MIDI Operations > Input Quantize...");
    h.run_steps(4);
    assert!(h.query_by_label(SWITCH).is_some());
    press(&mut h, Key::Escape);
    assert!(!h.state().ui.show_input_quantize, "Escape closes the settings window, which is on top");
    assert!(h.state().ui.show_transport, "and leaves Transport open");
    press(&mut h, Key::Escape);
    assert!(!h.state().ui.show_transport);
}

#[test]
fn hide_floating_windows_closes_the_settings_window() {
    let mut h = harness(2000.0);
    menus::invoke_menu(h.state_mut(), "event.input_quantize", "Event > MIDI Operations > Input Quantize...");
    h.run_steps(4);
    assert!(h.query_by_label(SWITCH).is_some());
    h.state_mut().run("window.hide_floating", json!({})).unwrap();
    h.run_steps(4);
    assert!(h.query_by_label(SWITCH).is_none());
}

#[test]
fn a_grid_longer_than_the_engine_records_with_shows_the_one_it_uses() {
    let mut h = harness(2000.0);
    let reported = h.state_mut().run("event.input_quantize", json!({"grid": 40_000})).unwrap();
    h.run_steps(4);
    let ticks = reported["grid_ticks"].as_f64().unwrap();
    assert_eq!(ticks, 15_360.0, "the command reports what a take uses");
    assert!(key_grid(&h).as_deref() == Some("15360 ticks"), "the toolbar shows it too");
}
