//! The Mix window's surround panner is a set of sliders to the keyboard and to assistive technology.
use egui::accesskit::{Action, ActionData, Role};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_model::SurroundPan;
use soundcraft_ui_egui::{Services, SoundApp};

const ACROSS: &str = "Surround pan left to right, Kick";
const DEPTH: &str = "Surround pan back to front, Kick";
const DIVERGENCE: &str = "Divergence, Kick";
const HEIGHT: &str = "Z (height), Kick";

/// The Mix window of the demo with a main output that has height speakers, and Kick a little left of the front centre.
fn mix() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("setup.main_format", json!({"format": "7.1.4"})).unwrap();
    app.run("mix.surround_pan", json!({"track": "Kick", "x": -0.12, "y": 1.0, "z": 0.5, "divergence": 0.0})).unwrap();
    app.run("window.mix", json!({})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn pan(h: &Harness<'_, SoundApp>) -> SurroundPan {
    h.state().engine.session().track_by_name("Kick").unwrap().mixer.surround.unwrap()
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    chord(h, key, Modifiers::NONE);
}

fn chord(h: &mut Harness<'_, SoundApp>, key: Key, modifiers: Modifiers) {
    h.event(Event::ModifiersChanged(modifiers));
    for pressed in [true, false] {
        h.event(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
    }
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
}

fn focused(h: &Harness<'_, SoundApp>, name: &str) -> bool {
    h.get_by_role_and_label(Role::Slider, name).accesskit_node().is_focused()
}

#[test]
fn the_keyboard_places_a_track_in_the_surround_field() {
    let mut h = mix();
    h.get_by_role_and_label(Role::Slider, ACROSS).focus();
    h.run_steps(2);
    let steps = h.state().engine.undo_history().len();
    let start = pan(&h);
    for _ in 0..3 {
        press(&mut h, Key::ArrowRight);
    }
    assert_eq!(pan(&h).x, 0.0, "the steps pass through the centre from anywhere");
    press(&mut h, Key::ArrowDown);
    assert!(pan(&h).y < start.y, "down moves it to the back");
    assert!(focused(&h, ACROSS), "the arrows move the puck, not the focus");
    assert_eq!(h.state().engine.undo_history().len(), steps + 1, "one visit is one undo step");

    for (name, key) in [(DEPTH, Key::ArrowDown), (DIVERGENCE, Key::ArrowRight), (HEIGHT, Key::ArrowUp)] {
        press(&mut h, Key::Tab);
        assert!(focused(&h, name), "Tab goes on to {name}");
        let (before, steps) = (pan(&h), h.state().engine.undo_history().len());
        press(&mut h, key);
        assert_ne!(pan(&h), before, "{name} moves");
        assert_eq!(h.state().engine.undo_history().len(), steps + 1, "{name} has an undo step of its own");
    }
    let end = pan(&h);
    assert!(end.divergence > 0.0 && end.z > start.z, "{end:?}");
    press(&mut h, Key::Tab);
    assert!(!focused(&h, HEIGHT), "Tab leaves the panner");
}

/// The focused panner leaves Ctrl+Z, Ctrl+Shift+Z and Space to the session, and keeps the focus.
#[test]
fn undo_and_play_work_from_the_keyboard_while_the_panner_has_the_focus() {
    let mut h = mix();
    h.get_by_role_and_label(Role::Slider, ACROSS).focus();
    h.run_steps(2);
    let start = pan(&h).x;
    press(&mut h, Key::ArrowRight);
    let moved = pan(&h).x;
    assert_ne!(moved, start);
    let undo = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    chord(&mut h, Key::Z, undo);
    assert_eq!(pan(&h).x, start, "Ctrl+Z takes the arrow key back");
    chord(&mut h, Key::Z, Modifiers { shift: true, ..undo });
    assert_eq!(pan(&h).x, moved, "Ctrl+Shift+Z brings it back");
    chord(&mut h, Key::Z, undo);

    // An arrow key after Undo starts a step of its own.
    let steps = h.state().engine.undo_history().len();
    press(&mut h, Key::ArrowLeft);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1);
    chord(&mut h, Key::Z, undo);
    assert_eq!(pan(&h).x, start);

    press(&mut h, Key::Space);
    assert!(h.state().engine.transport.playing, "Space plays");
    press(&mut h, Key::Space);
    assert!(focused(&h, ACROSS));
}

/// Neither a second click nor the arrow keys join the undo step of the click before.
#[test]
fn each_click_and_the_keys_after_it_are_undo_steps_of_their_own() {
    let mut h = mix();
    let square = h.get_by_role_and_label(Role::Slider, ACROSS).rect();
    let steps = h.state().engine.undo_history().len();
    for at in [square.left_center(), square.right_center()] {
        let pos = square.center() + (at - square.center()) * 0.5;
        h.event(Event::PointerMoved(pos));
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            h.run_steps(1);
        }
    }
    assert!(pan(&h).x > 0.0, "the puck went where the pointer is");
    assert_eq!(h.state().engine.undo_history().len(), steps + 2);
    h.get_by_role_and_label(Role::Slider, ACROSS).focus();
    h.run_steps(2);
    press(&mut h, Key::ArrowLeft);
    assert_eq!(h.state().engine.undo_history().len(), steps + 3);
}

#[test]
fn assistive_technology_reads_and_sets_the_surround_field() {
    let mut h = mix();
    let read = |h: &Harness<'_, SoundApp>, name: &str| {
        let node = h.get_by_role_and_label(Role::Slider, name);
        let node = node.accesskit_node();
        (node.numeric_value().unwrap(), node.min_numeric_value().unwrap(), node.max_numeric_value().unwrap())
    };
    assert_eq!(read(&h, ACROSS), (-12.0, -100.0, 100.0));
    assert_eq!(read(&h, HEIGHT), (50.0, 0.0, 100.0));

    let y = pan(&h).y;
    for (name, action, data) in [
        (ACROSS, Action::SetValue, Some(ActionData::NumericValue(40.0))),
        (DEPTH, Action::Decrement, None),
        (DIVERGENCE, Action::Increment, None),
        (HEIGHT, Action::SetValue, Some(ActionData::NumericValue(900.0))),
    ] {
        let node = h.get_by_role_and_label(Role::Slider, name).accesskit_node();
        let (target_node, target_tree) = node.locate();
        h.event(Event::AccessKitActionRequest(egui::accesskit::ActionRequest { action, target_node, target_tree, data }));
        h.run_steps(2);
    }
    let p = pan(&h);
    assert!((p.x - 0.4).abs() < 1e-3 && p.y < y && p.divergence > 0.0, "{p:?}");
    assert_eq!(p.z, 1.0, "a value past the end stops there");
}
