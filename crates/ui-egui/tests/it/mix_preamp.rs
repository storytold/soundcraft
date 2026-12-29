//! The preamp on the mixer's strips: its switch, its window and what the keys held reach.

use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_engine::cmd::preamp::of;
use soundcraft_model::PREAMP_SLOT;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness(window: MainWindow) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for (name, kind) in [("Kick", "audio"), ("Keys", "instrument"), ("Notes", "midi"), ("Voice", "audio")] {
        app.run("track.new", json!({"name": name, "kind": kind})).unwrap();
    }
    app.ui.window = window;
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1500.0, 1000.0))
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

fn click(h: &mut Harness<'_, SoundApp>, name: &str, modifiers: Modifiers) {
    let pos = h.get_by_role_and_label(Role::Button, name).rect().center();
    h.event(Event::ModifiersChanged(modifiers));
    h.hover_at(pos);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers });
        h.run_steps(2);
    }
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(3);
}

fn all(h: &Harness<'_, SoundApp>) -> Vec<Option<bool>> {
    h.state().engine.session().tracks.iter().map(|t| of(t).map(|i| !i.bypass)).collect()
}

#[test]
fn every_track_with_a_sound_has_a_switch_and_no_value_in_db() {
    let mut h = harness(MainWindow::Mix);
    for name in ["Kick", "Keys", "Voice"] {
        assert!(h.query_by_role_and_label(Role::Button, &format!("Preamp of {name}")).is_some(), "{name}");
    }
    assert!(h.query_by_role_and_label(Role::Button, "Preamp of Notes").is_none(), "MIDI has no sound");
    assert_eq!(h.query_all_by_label_contains("Input Trim").count(), 0);
    click(&mut h, "Preamp of Keys", Modifiers::NONE);
    assert_eq!(all(&h), [None, Some(true), None, None]);
    click(&mut h, "Preamp of Keys", Modifiers::NONE);
    assert_eq!(all(&h)[1], Some(false));
    click(&mut h, "Preamp of Kick", Modifiers::ALT);
    assert_eq!(all(&h), [Some(true), Some(true), None, Some(true)]);
    let id = soundcraft_ui_egui::menus::command_for_path("Options > Activate HEAT", &soundcraft_ui_egui::menus::ui_aliases()).unwrap();
    h.state_mut().run(&id, json!({})).unwrap();
    assert_eq!(all(&h), [Some(false), Some(false), None, Some(false)]);
}

#[test]
fn a_click_opens_valvra_on_that_track_without_turning_it_on() {
    let mut h = harness(MainWindow::Mix);
    click(&mut h, "Preamp, preamp settings of Voice", Modifiers::NONE);
    let voice = h.state().engine.session().tracks.iter().find(|t| t.name == "Voice").unwrap().id;
    assert_eq!(h.state().ui.plugin_windows, [(voice, PREAMP_SLOT)]);
    assert_eq!(all(&h)[3], Some(false));
    h.run_steps(4);
    // Its circuits, and a knob of it.
    click(&mut h, "Culture Vulture", Modifiers::NONE);
    let mode = |h: &Harness<'_, SoundApp>| of(h.state().engine.session().track(voice).unwrap()).unwrap().params["mode"];
    assert_eq!(mode(&h), 2.0);
    let at = h.get_by_role_and_label(Role::Slider, "Realism").rect().center();
    h.hover_at(at);
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    for k in 1..=5 {
        h.hover_at(at - vec2(0.0, 8.0 * k as f32));
        h.run_steps(1);
    }
    h.event(Event::PointerButton { pos: at - vec2(0.0, 40.0), button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    let of_voice = |h: &Harness<'_, SoundApp>| of(h.state().engine.session().track(voice).unwrap()).unwrap().params["realism"];
    assert!(of_voice(&h) > 0.5, "{}", of_voice(&h));
    // The whole turn is one step.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(of_voice(&h) < 0.4);
}

#[test]
fn the_edit_window_has_it_as_a_column() {
    let mut h = harness(MainWindow::Edit);
    h.state_mut().run("view.edit_mic_preamps", json!({})).unwrap();
    h.run_steps(3);
    click(&mut h, "Preamp of Kick", Modifiers::NONE);
    assert_eq!(all(&h)[0], Some(true));
}

/// Settings saved before the strips had one show the section once; hidden after that, it stays hidden.
#[test]
fn older_settings_show_the_section_once() {
    let mut h = harness(MainWindow::Mix);
    let ui = &mut h.state_mut().ui;
    (ui.mix_views, ui.preamp_shown) = (vec!["io".into(), "console".into()], false);
    h.run_steps(2);
    assert_eq!(h.state().ui.mix_views, ["io", "mic_preamps"]);
    h.state_mut().run("view.mix_section", json!({"section": "mic_preamps"})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_role_and_label(Role::Button, "Preamp of Kick").is_none());
}
