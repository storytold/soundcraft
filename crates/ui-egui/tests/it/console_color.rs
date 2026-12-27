//! Console Color on the mixer's strips: the switch, the Dry/Wet knob, its readout and what the keys held reach.

use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_engine::cmd::console_color::{ConsoleColor, of};
use soundcraft_ui_egui::{Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for name in ["Kick", "Bass", "Voice"] {
        app.run("track.new", json!({"name": name})).unwrap();
    }
    app.run("window.mix", json!({})).unwrap();
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1200.0, 1000.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    h
}

fn button(h: &mut Harness<'_, SoundApp>, pos: Pos2, pressed: bool, modifiers: Modifiers) {
    h.hover_at(pos);
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers });
    h.run_steps(2);
}

fn all(h: &Harness<'_, SoundApp>) -> Vec<Option<(bool, f32)>> {
    h.state().engine.session().tracks.iter().map(|t| of(t).map(|ConsoleColor { on, amount, .. }| (on, amount))).collect()
}

fn drag(h: &mut Harness<'_, SoundApp>, name: &str, up: f32, modifiers: Modifiers) {
    let at = h.get_by_role_and_label(Role::Slider, name).rect().center();
    h.event(Event::ModifiersChanged(modifiers));
    button(h, at, true, modifiers);
    for k in 1..=6 {
        h.hover_at(at - vec2(0.0, up * k as f32 / 6.0));
        h.run_steps(1);
    }
    button(h, at - vec2(0.0, up), false, modifiers);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
}

#[test]
fn the_switch_and_the_knob_color_one_track() {
    let mut h = harness();
    assert_eq!(all(&h), [None, None, None]);
    h.get_by_role_and_label(Role::Button, "Console Color for Bass").click();
    h.run_steps(3);
    assert_eq!(all(&h), [None, Some((true, 50.0)), None]);
    h.get_by_role_and_label(Role::Button, "Console Color for Bass").click();
    h.run_steps(3);
    assert_eq!(all(&h)[1], Some((false, 50.0)), "off keeps the amount");
    // The knob turns it up from nothing, and the whole turn is one step.
    drag(&mut h, "Kick color amount", 60.0, Modifiers::NONE);
    let (on, amount) = all(&h)[0].unwrap();
    assert!(on && (25.0..=31.0).contains(&amount), "{amount}");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(all(&h)[0], None);
}

#[test]
fn with_alt_the_knob_reaches_every_track_and_the_menu_switch_compares() {
    let mut h = harness();
    drag(&mut h, "Voice color amount", 60.0, Modifiers::ALT);
    let now = all(&h);
    assert!(now[0].is_some() && now[0] == now[1] && now[1] == now[2], "{now:?}");
    let aliases = soundcraft_ui_egui::menus::ui_aliases();
    let id = soundcraft_ui_egui::menus::command_for_path("Options > Activate HEAT", &aliases).unwrap();
    h.state_mut().run(&id, json!({})).unwrap();
    assert!(all(&h).iter().all(|c| !c.unwrap().0));
}

/// Settings saved before the mixer had it show it once; hidden after that, it stays hidden.
#[test]
fn older_settings_show_the_section_once() {
    let mut h = harness();
    let ui = &mut h.state_mut().ui;
    (ui.mix_views, ui.console_shown) = (vec!["io".into()], false);
    h.run_steps(2);
    assert!(h.state().ui.mix_views.iter().any(|v| v == "console"));
    h.state_mut().run("view.mix_section", json!({"section": "console"})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_role_and_label(Role::Button, "Console Color for Kick").is_none());
}
