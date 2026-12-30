use egui::{Event, Key, Modifiers, PointerButton, accesskit::Role, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_model::ClipContent;
use soundcraft_ui_egui::{Services, SoundApp};

/// The MIDI Event List of a clip with two notes.
fn event_list() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"kind": "midi", "name": "Keys"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "end": 96_000})).unwrap()["clip"].clone();
    for start in [0, 960] {
        app.run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": start, "velocity": 100})).unwrap();
    }
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app.run("window.event_list", json!({})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    h
}

fn velocities(h: &Harness<'_, SoundApp>) -> Vec<u8> {
    let s = h.state().engine.session();
    let ClipContent::Midi { sequence } = &s.track_by_name("Keys").unwrap().clips()[0].content else { panic!("a MIDI clip") };
    sequence.notes.iter().map(|n| n.velocity).collect()
}

/// Presses on the velocity of note `n` and lets go after `steps` moves, each four pixels to the left.
fn press(h: &mut Harness<'_, SoundApp>, n: usize, steps: u8) {
    let mut at = h.get_all_by_role_and_label(Role::SpinButton, "Note velocity").nth(n).expect("the note's velocity").rect().center();
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(at));
    h.event(button(at, true));
    for _ in 0..steps {
        at.x -= 4.0;
        h.event(Event::PointerMoved(at));
    }
    h.event(button(at, false));
    h.run_steps(3);
}

fn type_digits(h: &mut Harness<'_, SoundApp>, digits: &str) {
    for digit in digits.chars() {
        h.event(Event::Text(digit.into()));
        h.run_steps(2);
    }
}

fn undo(h: &mut Harness<'_, SoundApp>) {
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
}

#[test]
fn a_velocity_dragged_in_the_event_list_is_one_undo_step() {
    let mut h = event_list();
    press(&mut h, 0, 10);
    let first = velocities(&h);
    assert!(first[0] < 95 && first[1] == 100, "{first:?}");
    press(&mut h, 0, 10);
    let second = velocities(&h);
    assert!(second[0] < first[0], "{second:?}");
    press(&mut h, 1, 10);
    assert!(velocities(&h)[1] < 95, "{:?}", velocities(&h));
    for before in [second, first, vec![100, 100]] {
        undo(&mut h);
        assert_eq!(velocities(&h), before);
    }
}

#[test]
fn a_velocity_dragged_while_another_field_is_typed_in_is_one_undo_step() {
    let mut h = event_list();
    // A click opens the field of the first note, and a drag elsewhere leaves it open.
    press(&mut h, 0, 0);
    press(&mut h, 1, 10);
    let first = velocities(&h);
    assert!(h.ctx.egui_wants_keyboard_input() && first[1] < 95, "{first:?}");
    press(&mut h, 1, 10);
    assert!(velocities(&h)[1] < first[1], "{:?}", velocities(&h));
    undo(&mut h);
    assert_eq!(velocities(&h), first);
}

/// A step of the history holds what was done in one go, so what is typed after a drag elsewhere is a step after it.
#[test]
fn a_velocity_typed_before_and_after_the_drag_of_another_is_a_step_on_each_side_of_it() {
    let mut h = event_list();
    press(&mut h, 0, 0);
    type_digits(&mut h, "6");
    let typed = velocities(&h);
    assert_eq!(typed, [6, 100]);
    press(&mut h, 1, 10);
    let dragged = velocities(&h);
    assert!(dragged[0] == 6 && dragged[1] < 95, "{dragged:?}");
    type_digits(&mut h, "4");
    assert_eq!(velocities(&h), [64, dragged[1]]);
    for before in [dragged, typed, vec![100, 100]] {
        undo(&mut h);
        assert_eq!(velocities(&h), before);
    }
}

#[test]
fn a_velocity_typed_in_the_event_list_is_one_undo_step() {
    let mut h = event_list();
    // A click opens the field, with its text selected.
    press(&mut h, 0, 0);
    type_digits(&mut h, "64");
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(velocities(&h), [64, 100]);
    undo(&mut h);
    assert_eq!(velocities(&h), [100, 100]);
}

#[test]
fn text_selected_with_the_mouse_does_not_split_the_undo_step_of_a_typed_velocity() {
    let mut h = event_list();
    press(&mut h, 0, 0);
    type_digits(&mut h, "64");
    press(&mut h, 0, 10);
    type_digits(&mut h, "8");
    h.key_press(Key::Enter);
    h.run_steps(2);
    let typed = velocities(&h);
    assert!(typed[0] != 64 && typed[0] != 100, "{typed:?}");
    undo(&mut h);
    assert_eq!(velocities(&h), [100, 100]);
}

/// An automation pass and what is dragged during it are one undo step.
#[test]
fn a_velocity_dragged_in_the_event_list_during_an_automation_pass_joins_its_undo_step() {
    let mut h = event_list();
    h.state_mut().run("mix.automation_mode", json!({"tracks": ["Keys"], "mode": "write"})).unwrap();
    let steps = h.state().engine.undo_history().len();
    h.state_mut().run("transport.play", json!({})).unwrap();
    h.run_steps(5);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1, "the pass writes automation");
    press(&mut h, 0, 10);
    let dragged = velocities(&h);
    assert!(dragged[0] < 95, "{dragged:?}");
    h.run_steps(5);
    h.state_mut().run("transport.stop", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1);
    assert_eq!(velocities(&h), dragged);
    undo(&mut h);
    assert_eq!(velocities(&h), [100, 100]);
}

#[test]
fn a_large_event_list_builds_only_visible_rows() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"kind": "midi", "name": "Keys"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "end": 960_000})).unwrap()["clip"].clone();
    for i in 0..300 {
        app.run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": i * 240, "velocity": 100})).unwrap();
    }
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app.run("window.event_list", json!({})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    let shown = h.query_all_by_role_and_label(Role::SpinButton, "Note velocity").count();
    assert!(shown > 0 && shown < 50, "expected only visible rows to be built, built {shown} of 300");
}
