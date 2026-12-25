//! Controls that used to be Tab stops without a name: the tabs under the tracks, the track list's show dots and the
//! Mix window's typed-in values. Each is found by its name here and used from the keyboard alone.
use egui::accesskit::{Action, Role, Toggled};
use egui::{Key, Pos2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable, by};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1600.0, 1000.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn press(h: &mut Harness<'_, SoundApp>, role: Role, label: &str) {
    h.get_by_role_and_label(role, label).focus();
    h.run_steps(1);
    h.key_press(Key::Enter);
    h.run_steps(3);
}

fn on(h: &Harness<'_, SoundApp>, role: Role, label: &str) -> bool {
    h.get_by_role_and_label(role, label).accesskit_node().toggled() == Some(Toggled::True)
}

#[test]
fn the_tabs_under_the_tracks_say_what_they_are_and_whether_they_are_open() {
    let mut h = harness();
    for tab in ["MIDI EDITOR", "MEMORY LOCATIONS", "UNDO HISTORY"] {
        let before = on(&h, Role::Button, tab);
        press(&mut h, Role::Button, tab);
        assert_ne!(on(&h, Role::Button, tab), before, "{tab}");
    }
}

#[test]
fn the_dot_in_the_track_list_shows_and_hides_its_track() {
    let mut h = harness();
    let hidden = |h: &Harness<'_, SoundApp>| h.state().engine.session().tracks.iter().find(|t| t.name == "Snare").unwrap().hidden;
    assert!(on(&h, Role::CheckBox, "Show Snare") && !hidden(&h));
    press(&mut h, Role::CheckBox, "Show Snare");
    assert!(!on(&h, Role::CheckBox, "Show Snare") && hidden(&h));
    press(&mut h, Role::CheckBox, "Show Snare");
    assert!(on(&h, Role::CheckBox, "Show Snare") && !hidden(&h));
}

#[test]
fn a_volume_is_typed_in_the_mix_window_without_the_mouse() {
    let mut h = harness();
    h.state_mut().run("window.mix", json!({"value": true})).unwrap();
    h.run_steps(4);
    let volume = |h: &Harness<'_, SoundApp>| h.state().engine.session().tracks.iter().find(|t| t.name == "Snare").unwrap().mixer.volume_db;
    let before = volume(&h);
    let said = h.get_by_role_and_label(Role::Button, "Type Snare volume").accesskit_node().value();
    assert!(said.is_some_and(|v| !v.is_empty()), "the button says the current value");
    press(&mut h, Role::Button, "Type Snare volume");
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.event(egui::Event::Text("-20".into()));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(volume(&h) < before && (volume(&h) + 20.0).abs() < 0.01, "{}", volume(&h));
}

/// Typed in without the mouse, the button has the focus again, and one long press of Enter counts once. After a click
/// the keys are the session's again.
#[test]
fn a_typed_value_gives_the_focus_back_to_the_button_that_opened_it() {
    let held = |h: &mut Harness<'_, SoundApp>, pressed| {
        h.event(egui::Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE });
        h.run_steps(3);
    };
    for mouse in [false, true] {
        let mut h = harness();
        h.state_mut().run("window.mix", json!({"value": true})).unwrap();
        h.run_steps(4);
        let name = "Type Snare volume";
        let button = |h: &Harness<'_, SoundApp>| h.query_by_role_and_label(Role::Button, name).map(|n| n.accesskit_node().is_focused());
        if mouse {
            let pos = h.get_by_role_and_label(Role::Button, name).rect().center();
            h.event(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            }
            h.run_steps(3);
        } else {
            h.get_by_role_and_label(Role::Button, name).focus();
            h.run_steps(1);
            (0..4).for_each(|_| held(&mut h, true));
            held(&mut h, false);
        }
        assert_eq!(button(&h), None, "the field is open");
        (0..4).for_each(|_| held(&mut h, true));
        held(&mut h, false);
        assert_eq!(button(&h), Some(!mouse), "opened with the mouse: {mouse}");
    }
}

/// Every pan knob in the Mix window says which track it pans, and which side of a stereo track.
#[test]
fn no_two_pan_knobs_in_the_mix_window_have_the_same_name() {
    let mut h = harness();
    h.state_mut().run("window.mix", json!({"value": true})).unwrap();
    h.run_steps(4);
    let named = |n: &egui_kittest::Node<'_>| n.accesskit_node().label().unwrap_or_default();
    let knobs: Vec<String> = h.query_all_by_label_contains("(drag; double-click centres)").map(|n| named(&n)).collect();
    let distinct: std::collections::BTreeSet<&String> = knobs.iter().collect();
    assert!(distinct.len() > 2 && distinct.len() == knobs.len(), "{knobs:?}");
    let tracks: Vec<String> = h.state().engine.session().tracks.iter().map(|t| format!("{} pan ", t.name)).collect();
    assert!(knobs.iter().all(|k| tracks.iter().any(|t| k.starts_with(t))), "{knobs:?}");
}

/// Whether Tab stops at something without a name that lies under `at`.
fn silent_stop_at(h: &Harness<'_, SoundApp>, at: Pos2) -> bool {
    let silent = by().predicate(|n| {
        let named = |text: Option<String>| text.is_some_and(|text| !text.trim().is_empty());
        n.data().supports_action(Action::Focus) && !named(n.label()) && !named(n.value())
    });
    h.query_all(silent).any(|n| n.rect().contains(at))
}

/// Rulers, scroll bars, the track lanes, the space beside the mixer strips and what covers the window behind Preferences: a key did
/// nothing on them, so Tab passes them.
#[test]
fn tab_passes_what_only_the_pointer_works() {
    let mut h = harness();
    for ruler in ["min_secs", "key"] {
        h.state_mut().run("view.ruler", json!({"ruler": ruler, "visible": true})).unwrap();
    }
    h.run_steps(3);
    for (role, name) in [
        (Role::Label, "Bars|Beats"),
        (Role::Label, "Min:Secs"),
        (Role::Label, "Key"),
        (Role::ScrollBar, "Scroll the timeline"),
        (Role::ScrollBar, "Scroll the tracks"),
    ] {
        let node = h.get_by_role_and_label(role, name);
        assert!(!node.accesskit_node().data().supports_action(Action::Focus), "{name}");
    }
    assert!(!silent_stop_at(&h, pos2(800.0, 350.0)), "a track's lane");

    soundcraft_ui_egui::menus::invoke_menu(h.state_mut(), "setup.preferences", "Setup > Preferences...");
    h.run_steps(4);
    assert!(h.query_by_role_and_label(Role::Window, "SoundCraft Preferences").is_some());
    assert!(!silent_stop_at(&h, pos2(2.0, 998.0)), "behind Preferences");

    let mut h = harness();
    h.state_mut().run("window.mix", json!({"value": true})).unwrap();
    h.run_steps(4);
    assert!(!silent_stop_at(&h, pos2(1500.0, 500.0)), "beside the strips");
}
