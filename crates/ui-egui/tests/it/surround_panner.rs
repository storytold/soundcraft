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
    mix_in(false)
}

/// The same, with the Mix window separate or not.
fn mix_in(separate: bool) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("setup.main_format", json!({"format": "7.1.4"})).unwrap();
    app.run("mix.surround_pan", json!({"track": "Kick", "x": -0.12, "y": 1.0, "z": 0.5, "divergence": 0.0})).unwrap();
    app.run("window.mix", json!({})).unwrap();
    app.ui.mix_separate = separate;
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

/// Ctrl let go in the same pass as the arrow it was held for still makes that arrow a fine step.
#[test]
fn an_arrow_takes_the_step_of_its_own_modifiers() {
    let moved = |let_go_at_once: bool| {
        let mut h = mix();
        h.get_by_role_and_label(Role::Slider, DIVERGENCE).focus();
        h.run_steps(2);
        let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
        let events = &mut h.input_mut().events;
        events.push(Event::ModifiersChanged(ctrl));
        events.push(Event::Key { key: Key::ArrowRight, physical_key: None, pressed: true, repeat: false, modifiers: ctrl });
        if let_go_at_once {
            events.push(Event::ModifiersChanged(Modifiers::NONE));
        }
        h.run_steps(2);
        pan(&h).divergence
    };
    assert!(moved(false) > 0.0);
    assert_eq!(moved(true), moved(false));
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

/// Values set on several sliders in one pass all arrive.
#[test]
fn assistive_technology_sets_two_values_at_once() {
    let mut h = mix();
    for (name, value) in [(ACROSS, 40.0), (HEIGHT, 80.0), (DIVERGENCE, 20.0)] {
        let (target_node, target_tree) = h.get_by_role_and_label(Role::Slider, name).accesskit_node().locate();
        let data = Some(ActionData::NumericValue(value));
        let request = egui::accesskit::ActionRequest { action: Action::SetValue, target_node, target_tree, data };
        h.input_mut().events.push(Event::AccessKitActionRequest(request));
    }
    h.run_steps(2);
    let p = pan(&h);
    for (got, want) in [(p.x, 0.4), (p.z, 0.8), (p.divergence, 0.2)] {
        assert!((got - want).abs() < 1e-3, "{p:?}");
    }
}

/// Requests that arrive together apply in the order they came.
#[test]
fn a_value_set_after_a_step_replaces_it() {
    let mut h = mix();
    let (target_node, target_tree) = h.get_by_role_and_label(Role::Slider, DIVERGENCE).accesskit_node().locate();
    for (action, data) in [(Action::Increment, None), (Action::SetValue, Some(ActionData::NumericValue(40.0)))] {
        let request = egui::accesskit::ActionRequest { action, target_node, target_tree, data };
        h.input_mut().events.push(Event::AccessKitActionRequest(request));
    }
    h.run_steps(2);
    assert!((pan(&h).divergence - 0.4).abs() < 1e-3, "{:?}", pan(&h));
}

/// A click is an undo step of its own: what assistive technology sets after it, with no move of the focus, is another.
#[test]
fn a_value_set_after_a_click_is_an_undo_step_of_its_own() {
    let mut h = mix_in(true);
    let square = h.get_by_role_and_label(Role::Slider, ACROSS).rect();
    let steps = h.state().engine.undo_history().len();
    let pos = square.center() + (square.right_center() - square.center()) * 0.5;
    h.event(Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    let clicked = pan(&h).x;
    assert!(clicked > 0.0);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1);
    let (target_node, target_tree) = h.get_by_role_and_label(Role::Slider, ACROSS).accesskit_node().locate();
    let data = Some(ActionData::NumericValue(-40.0));
    h.event(Event::AccessKitActionRequest(egui::accesskit::ActionRequest { action: Action::SetValue, target_node, target_tree, data }));
    h.run_steps(2);
    assert!(pan(&h).x < 0.0);
    assert_eq!(h.state().engine.undo_history().len(), steps + 2, "the click is not joined by what follows it");
    let undo = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    chord(&mut h, Key::Z, undo);
    assert_eq!(pan(&h).x, clicked, "Undo takes back the value set only, not the click");
}

/// An arrow key and a value set in the same pass apply in the order they came, whichever came first.
#[test]
fn a_key_and_a_value_set_in_one_pass_apply_in_the_order_they_came() {
    let after = |value_first: bool| {
        let mut h = mix();
        h.get_by_role_and_label(Role::Slider, DIVERGENCE).focus();
        h.run_steps(2);
        let (target_node, target_tree) = h.get_by_role_and_label(Role::Slider, DIVERGENCE).accesskit_node().locate();
        let data = Some(ActionData::NumericValue(40.0));
        let set = Event::AccessKitActionRequest(egui::accesskit::ActionRequest { action: Action::SetValue, target_node, target_tree, data });
        let key = Event::Key { key: Key::ArrowRight, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let events = &mut h.input_mut().events;
        if value_first {
            events.extend([set, key]);
        } else {
            events.extend([key, set]);
        }
        h.run_steps(2);
        pan(&h).divergence
    };
    assert!((after(false) - 0.4).abs() < 1e-3, "the value set last wins");
    assert!((after(true) - 0.45).abs() < 1e-3, "a step after it moves from it");
}

/// A request for a node of another tree is not for the panner, though the node's number is the same.
#[test]
fn a_request_for_another_tree_leaves_the_panner_alone() {
    let mut h = mix();
    let (target_node, _) = h.get_by_role_and_label(Role::Slider, DIVERGENCE).accesskit_node().locate();
    let target_tree = egui::accesskit::TreeId(egui::accesskit::Uuid::from_u128(1));
    let data = Some(ActionData::NumericValue(40.0));
    h.input_mut().events.push(Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
        action: Action::SetValue,
        target_node,
        target_tree,
        data,
    }));
    h.run_steps(2);
    assert_eq!(pan(&h).divergence, 0.0);
}

/// A click and a value set in the same pass apply in the order they came, on the square and on a small slider.
#[test]
fn a_click_and_a_value_set_in_one_pass_apply_in_the_order_they_came() {
    // (control, the value that is set, a value read after)
    type Read = fn(&SurroundPan) -> f32;
    let cases: [(&str, f64, Read); 2] = [(ACROSS, -40.0, |p| p.x), (DIVERGENCE, 90.0, |p| p.divergence)];
    for (name, value, read) in cases {
        let after = |set_first: bool| {
            let mut h = mix();
            let rect = h.get_by_role_and_label(Role::Slider, name).rect();
            let pos = rect.center() + (rect.right_center() - rect.center()) * 0.5;
            let (target_node, target_tree) = h.get_by_role_and_label(Role::Slider, name).accesskit_node().locate();
            let data = Some(ActionData::NumericValue(value));
            let set = Event::AccessKitActionRequest(egui::accesskit::ActionRequest { action: Action::SetValue, target_node, target_tree, data });
            let click =
                [true, false].map(|pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            let events = &mut h.input_mut().events;
            events.push(Event::PointerMoved(pos));
            if set_first {
                events.push(set.clone());
            }
            events.extend(click);
            if !set_first {
                events.push(set);
            }
            h.run_steps(2);
            read(&pan(&h))
        };
        let want = (value / 100.0) as f32;
        assert!((after(false) - want).abs() < 1e-3, "{name}: the value set last wins");
        assert!((after(true) - want).abs() > 0.05, "{name}: the click after a value set wins");
    }
}

/// An arrow key in the pass right after Tab brought the focus is the slider's, not a move of the focus.
#[test]
fn an_arrow_key_right_after_the_focus_came_stays_on_the_slider() {
    let mut h = mix();
    h.get_by_role_and_label(Role::Slider, DIVERGENCE).focus();
    h.step();
    assert!(focused(&h, DIVERGENCE));
    let down = Event::Key { key: Key::ArrowDown, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    h.input_mut().events.push(down);
    h.step();
    h.run_steps(2);
    assert!(focused(&h, DIVERGENCE), "the arrow key does not move the focus");
}

/// Leaving the panner for another control ends its undo step, though nothing else does while Mix is separate.
#[test]
fn a_value_set_after_the_focus_left_the_panner_is_an_undo_step_of_its_own() {
    let mut h = mix_in(true);
    h.get_by_role_and_label(Role::Slider, HEIGHT).focus();
    h.run_steps(2);
    let steps = h.state().engine.undo_history().len();
    press(&mut h, Key::ArrowUp);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1);
    press(&mut h, Key::Tab);
    assert!(!focused(&h, HEIGHT));
    let (target_node, target_tree) = h.get_by_role_and_label(Role::Slider, HEIGHT).accesskit_node().locate();
    let data = Some(ActionData::NumericValue(20.0));
    h.event(Event::AccessKitActionRequest(egui::accesskit::ActionRequest { action: Action::SetValue, target_node, target_tree, data }));
    h.run_steps(2);
    assert_eq!(h.state().engine.undo_history().len(), steps + 2, "the visit is not joined by what follows it");
}
