//! The mixer's faders and pan knobs are sliders to the keyboard and to assistive technology, in the Mix window, the
//! Output and Send windows and the Edit window's volume popup (#4552).
use egui::accesskit::{Action, ActionData, ActionRequest, Role};
use egui::{Event, Key, Modifiers, PointerButton, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_model::{AutoParam, Track};
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

type App = Harness<'static, SoundApp>;

const FINE: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
const KICK: &str = "Kick level";
const SNARE: &str = "Snare level";
const KICK_PAN: &str = "Kick pan 1 (drag; double-click centres)";
const SEND: &str = "Send level fader";
const SEND_PAN: &str = "Send pan (drag; double-click centres)";

/// What a control sets.
type Value = fn(&App) -> f32;

fn track(h: &App, name: &str) -> Track {
    h.state().engine.session().track_by_name(name).unwrap().clone()
}

fn kick_level(h: &App) -> f32 {
    track(h, "Kick").mixer.volume_db
}

fn kick_pan(h: &App) -> f32 {
    track(h, "Kick").mixer.pan[0]
}

fn send_level(h: &App) -> f32 {
    track(h, "Snare").mixer.sends[0].as_ref().unwrap().level_db
}

fn send_pan(h: &App) -> f32 {
    track(h, "Snare").mixer.sends[0].as_ref().unwrap().pan
}

/// The demo session with the Mix window open, after `setup`. Each frame takes 50 ms.
fn open(setup: impl FnOnce(&mut SoundApp)) -> App {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("window.mix", json!({})).unwrap();
    setup(&mut app);
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.advance_test_clock(std::time::Duration::from_millis(50));
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn output_window(app: &mut SoundApp) {
    app.ui.output_window = Some(app.engine.session().track_by_name("Kick").unwrap().id);
}

fn send_window(app: &mut SoundApp) {
    app.ui.send_window = Some((app.engine.session().track_by_name("Snare").unwrap().id, 0));
}

/// The Edit window with Kick's volume popup open.
fn volume_popup() -> App {
    let mut h = open(|app| {
        app.ui.window = MainWindow::Edit;
        app.run("view.edit_io", json!({})).unwrap();
        app.run("track.height", json!({"tracks": ["Kick"], "height": "medium"})).unwrap();
    });
    h.get_by_label_contains("Kick volume").click_accesskit();
    h.run_steps(3);
    h
}

fn focus(h: &mut App, name: &str) {
    h.get_by_role_and_label(Role::Slider, name).focus();
    h.run_steps(2);
    assert!(focused(h, name), "{name} takes the focus");
}

fn focused(h: &App, name: &str) -> bool {
    h.get_by_role_and_label(Role::Slider, name).accesskit_node().is_focused()
}

fn key(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }
}

fn chord(h: &mut App, k: Key, modifiers: Modifiers) {
    h.event(Event::ModifiersChanged(modifiers));
    h.event(key(k, true, modifiers));
    h.event(key(k, false, modifiers));
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
}

fn press(h: &mut App, k: Key) {
    chord(h, k, Modifiers::NONE);
}

fn undo(h: &mut App) {
    chord(h, Key::Z, FINE);
}

fn redo(h: &mut App) {
    chord(h, Key::Z, Modifiers { shift: true, ..FINE });
}

/// Lets the keys rest long enough to let go of the fader.
fn rest(h: &mut App) {
    h.run_steps(15);
}

fn steps(h: &App) -> usize {
    h.state().engine.undo_history().len()
}

fn request(h: &mut App, name: &str, action: Action, value: Option<f64>) {
    let (target_node, target_tree) = h.get_by_role_and_label(Role::Slider, name).accesskit_node().locate();
    h.event(Event::AccessKitActionRequest(ActionRequest { action, target_node, target_tree, data: value.map(ActionData::NumericValue) }));
    h.run_steps(2);
}

fn drag(h: &mut App, name: &str, dy: f32) {
    let at = h.get_by_role_and_label(Role::Slider, name).rect().center();
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(at));
    h.event(button(at, true));
    h.run_steps(1);
    for part in 1..=4 {
        h.event(Event::PointerMoved(at + vec2(0.0, dy * part as f32 / 4.0)));
        h.run_steps(1);
    }
    h.event(button(at + vec2(0.0, dy), false));
    h.run_steps(2);
}

/// Resets a fader, and rests.
fn alt_click(h: &mut App, name: &str) {
    let at = h.get_by_role_and_label(Role::Slider, name).rect().center();
    h.event(Event::PointerMoved(at));
    h.event(Event::ModifiersChanged(Modifiers::ALT));
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::ALT });
    }
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    rest(h);
}

/// Types `text` in the readout named `name`, from the keyboard.
fn type_value(h: &mut App, name: &str, text: &str) {
    h.get_by_label(name).focus();
    h.run_steps(2);
    press(h, Key::Enter);
    chord(h, Key::A, FINE);
    h.event(Event::Text(text.into()));
    h.run_steps(1);
    press(h, Key::Enter);
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

/// The arrow keys move every fader and knob, a visit is one undo step, and the focus stays.
#[test]
fn the_arrow_keys_move_each_fader_and_pan_knob_in_every_window() {
    let strip: fn() -> App = || open(|_| {});
    let output: fn() -> App = || open(output_window);
    let send: fn() -> App = || open(send_window);
    // (window, control, its value, how far a press moves it)
    let cases: [(fn() -> App, &str, Value, f32); 7] = [
        (strip, KICK, kick_level, 1.0),
        (strip, KICK_PAN, kick_pan, 0.05),
        (output, "Kick output level", kick_level, 1.0),
        (output, "Kick output pan 1 (drag; double-click centres)", kick_pan, 0.05),
        (send, SEND, send_level, 1.0),
        (send, SEND_PAN, send_pan, 0.05),
        (volume_popup, KICK, kick_level, 1.0),
    ];
    for (window, name, value, step) in cases {
        let mut h = window();
        focus(&mut h, name);
        let (start, before, height) = (value(&h), steps(&h), track(&h, "Kick").height);
        press(&mut h, Key::ArrowDown);
        press(&mut h, Key::ArrowLeft);
        assert!(near(value(&h), start - 2.0 * step), "{name}: two presses go down two steps, from {start} to {}", value(&h));
        press(&mut h, Key::ArrowUp);
        press(&mut h, Key::ArrowRight);
        assert!(near(value(&h), start), "{name}: two presses go back up");
        chord(&mut h, Key::ArrowDown, FINE);
        let fine = start - value(&h);
        assert!(fine > 0.0 && fine < step, "{name}: Ctrl makes a smaller step ({fine})");
        assert_eq!(track(&h, "Kick").height, height, "{name}: Ctrl+Down doesn't also change the track height");
        assert!(focused(&h, name), "{name}: the arrows don't move the focus");
        assert_eq!(steps(&h), before + 1, "{name}: a visit is one undo step");
        let end = value(&h);
        undo(&mut h);
        assert!(near(value(&h), start), "{name}: Undo works with the focus on it");
        redo(&mut h);
        assert!(near(value(&h), end), "{name}: and so does Redo");
        press(&mut h, Key::Space);
        assert!(h.state().engine.transport.playing, "{name}: and Space plays");
        assert!(focused(&h, name));
    }
}

/// The fader that shows while the volume readout is held follows that press alone: it tells assistive technology that it is
/// off, where the one in the popup can be moved.
#[test]
fn the_fader_of_a_held_volume_readout_is_off() {
    let mut h = volume_popup();
    assert!(!h.get_by_role_and_label(Role::Slider, KICK).accesskit_node().is_disabled());
    press(&mut h, Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Slider, KICK).is_none(), "the popup is closed");
    let at = h.get_by_label_contains("Kick volume").rect().center();
    h.event(Event::PointerMoved(at));
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Slider, KICK).accesskit_node().is_disabled());
    let start = kick_level(&h);
    request(&mut h, KICK, Action::Increment, None);
    assert!(near(kick_level(&h), start), "and a request leaves it");
}

/// An arrow key in the pass right after the focus came is the control's, not a move of the focus.
#[test]
fn an_arrow_right_after_the_focus_came_moves_the_fader() {
    let mut h = open(|_| {});
    h.get_by_role_and_label(Role::Slider, KICK).focus();
    h.step();
    assert!(focused(&h, KICK));
    let start = kick_level(&h);
    h.input_mut().events.push(key(Key::ArrowDown, true, Modifiers::NONE));
    h.step();
    h.run_steps(2);
    assert!(focused(&h, KICK));
    assert!(kick_level(&h) < start);
}

/// One step down into silence and one step up again are each other's reverse, and neither end is passed.
#[test]
fn a_step_out_of_silence_takes_back_the_step_into_it() {
    let mut h = open(|app| {
        app.run("mix.volume", json!({"track": "Kick", "db": -78.5})).unwrap();
    });
    focus(&mut h, KICK);
    let mut last = 0.0;
    for _ in 0..6 {
        if kick_level(&h) > -144.0 {
            last = kick_level(&h);
            press(&mut h, Key::ArrowDown);
        }
    }
    assert_eq!(kick_level(&h), -144.0, "a few steps from the lowest levels reach silence");
    press(&mut h, Key::ArrowDown);
    assert_eq!(kick_level(&h), -144.0);
    press(&mut h, Key::ArrowUp);
    assert!((kick_level(&h) - last).abs() < 1.0, "{last} -> silence -> {}", kick_level(&h));
    h.state_mut().run("mix.volume", json!({"track": "Kick", "db": 11.5})).unwrap();
    press(&mut h, Key::ArrowUp);
    press(&mut h, Key::ArrowUp);
    assert_eq!(kick_level(&h), 12.0, "and stop at the top");
}

/// The presses of a visit are one undo step. A drag, a typed value, a command and another control before, between or
/// after them are steps of their own, also while another track may write automation, when all steps have one key.
#[test]
fn nothing_else_joins_the_undo_step_of_a_visit() {
    type Other = fn(&mut App);
    let others: [(&str, Other); 5] = [
        ("a drag of the same fader", |h| drag(h, KICK, 20.0)),
        ("a typed value", |h| type_value(h, "Type Kick volume", "-20")),
        ("a command", |h| {
            h.state_mut().run("mix.volume", json!({"track": "Kick", "db": -30.0})).unwrap();
            h.run_steps(2);
        }),
        ("another fader", |h| {
            focus(h, SNARE);
            press(h, Key::ArrowDown);
        }),
        ("its pan knob", |h| {
            focus(h, KICK_PAN);
            press(h, Key::ArrowDown);
        }),
    ];
    for writing in [false, true] {
        let mut h = open(|app| {
            if writing {
                app.run("mix.automation_mode", json!({"tracks": ["Hats"], "mode": "touch"})).unwrap();
                app.run("transport.play", json!({})).unwrap();
            }
        });
        for (what, other) in others {
            let case = format!("{what}, writing: {writing}");
            let state = |h: &App| (kick_level(h), track(h, "Snare").mixer.volume_db, kick_pan(h));
            let mut seen = vec![state(&h)];
            let before = steps(&h);
            for part in 0..5 {
                if part % 2 == 0 {
                    other(&mut h);
                } else {
                    focus(&mut h, KICK);
                    press(&mut h, Key::ArrowDown);
                    press(&mut h, Key::ArrowDown);
                }
                assert_ne!(state(&h), seen[part], "{case}: part {part} changes something");
                assert_eq!(steps(&h), before + part + 1, "{case}: part {part} is one undo step");
                seen.push(state(&h));
            }
            for was in seen.iter().rev().skip(1) {
                h.state_mut().run("edit.undo", json!({})).unwrap();
                assert_eq!(state(&h), *was, "{case}: Undo");
            }
            for was in &seen[1..] {
                h.state_mut().run("edit.redo", json!({})).unwrap();
                assert_eq!(state(&h), *was, "{case}: Redo");
            }
        }
    }
}

/// The Output window's fader keeps the focus when it is clicked or dragged: the keys that follow start a step of their own.
#[test]
fn the_mouse_on_a_focused_fader_makes_undo_steps_of_its_own() {
    const OUTPUT: &str = "Kick output level";
    let reset: fn(&mut App) = |h| {
        let at = h.get_by_role_and_label(Role::Slider, OUTPUT).rect().center();
        h.event(Event::PointerMoved(at));
        h.event(Event::ModifiersChanged(Modifiers::ALT));
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::ALT });
        }
        h.event(Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(2);
    };
    let by_mouse: [(&str, fn(&mut App)); 2] = [("Alt-click", reset), ("drag", |h| drag(h, OUTPUT, 20.0))];
    for writing in [false, true] {
        for (what, by_mouse) in by_mouse {
            let mut h = open(|app| {
                output_window(app);
                if writing {
                    app.run("mix.automation_mode", json!({"tracks": ["Hats"], "mode": "touch"})).unwrap();
                    app.run("transport.play", json!({})).unwrap();
                }
            });
            focus(&mut h, OUTPUT);
            let before = steps(&h);
            press(&mut h, Key::ArrowDown);
            by_mouse(&mut h);
            assert!(focused(&h, OUTPUT));
            let left_at = kick_level(&h);
            press(&mut h, Key::ArrowDown);
            assert_eq!(steps(&h), before + 3, "{what}, writing: {writing}");
            undo(&mut h);
            assert_eq!(kick_level(&h), left_at, "{what}, writing: {writing}: Undo takes back the press only");
        }
    }
}

/// Looking at another control and coming back starts another visit, and so does Undo.
#[test]
fn a_visit_ends_when_the_focus_leaves_and_at_undo() {
    let mut h = open(|_| {});
    focus(&mut h, KICK);
    press(&mut h, Key::ArrowDown);
    let (once, before) = (kick_level(&h), steps(&h));
    focus(&mut h, SNARE);
    focus(&mut h, KICK);
    press(&mut h, Key::ArrowDown);
    assert_eq!(steps(&h), before + 1);
    undo(&mut h);
    assert_eq!(kick_level(&h), once);
    press(&mut h, Key::ArrowUp);
    undo(&mut h);
    assert_eq!(kick_level(&h), once, "the press after Undo is a step of its own");
}

/// An arrow key can bring the focus to a fader too. What was typed before stays an undo step of its own.
#[test]
fn a_visit_that_an_arrow_key_brought_is_an_undo_step_of_its_own() {
    let mut h = open(|_| {});
    let focused = |h: &App| h.get_by_role_and_label(Role::Slider, KICK).accesskit_node().is_focused();
    let arrived = [Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight].into_iter().any(|way| {
        type_value(&mut h, "Type Kick volume", "-20");
        press(&mut h, way);
        focused(&h)
    });
    assert!(arrived, "an arrow key moves the focus from the readout to the fader");
    let (typed, before) = (kick_level(&h), steps(&h));
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::ArrowDown);
    assert!(kick_level(&h) < typed);
    assert_eq!(steps(&h), before + 1);
    undo(&mut h);
    assert_eq!(kick_level(&h), typed);
}

/// A key held down repeats: that is one undo step too.
#[test]
fn a_held_arrow_key_is_one_undo_step() {
    let mut h = open(|_| {});
    focus(&mut h, KICK);
    let (start, before) = (kick_level(&h), steps(&h));
    for _ in 0..6 {
        // egui marks a press of a key that is down as a repeat.
        h.event(key(Key::ArrowDown, true, Modifiers::NONE));
        h.run_steps(1);
    }
    h.event(key(Key::ArrowDown, false, Modifiers::NONE));
    rest(&mut h);
    assert!(near(kick_level(&h), start - 6.0));
    assert_eq!(steps(&h), before + 1);
    undo(&mut h);
    assert_eq!(kick_level(&h), start);
}

#[test]
fn assistive_technology_reads_steps_and_sets_a_fader_and_a_pan_knob() {
    for (window, name, value, scale) in
        [(open as fn(fn(&mut SoundApp)) -> App, KICK, kick_level as Value, 1.0), (open, KICK_PAN, kick_pan, 100.0), (open, SEND_PAN, send_pan, 100.0)]
    {
        let mut h = window(if name == SEND_PAN { send_window } else { |_| {} });
        let read = |h: &App| {
            let node = h.get_by_role_and_label(Role::Slider, name);
            let node = node.accesskit_node();
            [node.numeric_value(), node.min_numeric_value(), node.max_numeric_value(), node.numeric_value_step()].map(Option::unwrap)
        };
        let [now, min, max, step] = read(&h);
        assert!((now - f64::from(value(&h)) * scale).abs() < 0.51 && min < now && now < max && step > 0.0, "{name}: {now} in {min}..{max}");
        let before = steps(&h);
        request(&mut h, name, Action::Increment, None);
        assert!((read(&h)[0] - now - step).abs() < 0.01, "{name}: up by the step it reports");
        request(&mut h, name, Action::Decrement, None);
        assert!((read(&h)[0] - now).abs() < 0.01, "{name}: and down");
        let target = min + (max - min) * 0.75;
        request(&mut h, name, Action::SetValue, Some(target));
        assert!((read(&h)[0] - target).abs() < 0.51, "{name}: set to {target}");
        assert_eq!(steps(&h), before + 3, "{name}: without the focus, each is an undo step");
        request(&mut h, name, Action::SetValue, Some(max * 10.0));
        assert_eq!(read(&h)[0], max, "{name}: a value past the end stops there");
    }
}

/// On a Mac, VoiceOver's slider keys set a value far away where one is taken. There a set value, which macOS lets through
/// although only the steps are offered, does nothing.
#[test]
fn on_a_mac_assistive_technology_only_steps_a_fader_and_a_pan_knob() {
    for (name, value) in [(KICK, kick_level as Value), (KICK_PAN, kick_pan)] {
        for mac in [false, true] {
            let mut h = open(|_| {});
            if mac {
                h.ctx.set_os(egui::os::OperatingSystem::Mac);
                h.run_steps(2);
            }
            let offers = |h: &App, action| h.get_by_role_and_label(Role::Slider, name).accesskit_node().data().supports_action(action);
            assert!(offers(&h, Action::Increment) && offers(&h, Action::Decrement), "{name}, Mac {mac}");
            assert_eq!(offers(&h, Action::SetValue), !mac, "{name}, Mac {mac}");
            let start = value(&h);
            request(&mut h, name, Action::SetValue, Some(7.8));
            assert_eq!(value(&h) == start, mac, "{name}, Mac {mac}");
            let before = value(&h);
            request(&mut h, name, Action::Increment, None);
            assert!(value(&h) > before, "{name}, Mac {mac}: stepped");
        }
    }
}

/// Requests for one fader while the focus is on another control are undo steps of their own too.
#[test]
fn requests_beside_the_focus_are_undo_steps_of_their_own() {
    let mut h = open(|_| {});
    focus(&mut h, SNARE);
    press(&mut h, Key::ArrowDown);
    let before = steps(&h);
    request(&mut h, KICK, Action::Decrement, None);
    request(&mut h, KICK, Action::Decrement, None);
    assert_eq!(steps(&h), before + 2);
}

/// The pan of a stereo track's send is off: it offers no action and ignores a request.
#[test]
fn a_send_pan_that_is_off_cannot_be_moved() {
    let mut h = open(|app| {
        let pad = app.engine.session().track_by_name("Pad").unwrap().id;
        app.run("mix.new_bus", json!({"name": "Wide", "format": "stereo"})).unwrap();
        app.run("mix.send", json!({"track": pad.0, "slot": 0, "bus": "Wide"})).unwrap();
        app.ui.send_window = Some((pad, 0));
    });
    let pan = |h: &App| track(h, "Pad").mixer.sends[0].as_ref().unwrap().pan;
    let start = pan(&h);
    assert!(!h.get_by_role_and_label(Role::Slider, SEND_PAN).accesskit_node().data().supports_action(Action::Increment));
    request(&mut h, SEND_PAN, Action::Increment, None);
    request(&mut h, SEND_PAN, Action::SetValue, Some(50.0));
    assert_eq!(pan(&h), start);
}

/// A linked track follows by as much, and one Undo takes both back.
#[test]
fn the_arrow_keys_move_linked_tracks_along() {
    let mut h = open(|app| {
        let ids = ["Kick", "Snare"].map(|name| app.engine.session().track_by_name(name).unwrap().id.0);
        app.run("track.group", json!({"tracks": ids})).unwrap();
    });
    let levels = |h: &App| [kick_level(h), track(h, "Snare").mixer.volume_db];
    let start = levels(&h);
    focus(&mut h, KICK);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::ArrowDown);
    let moved = levels(&h);
    assert!(moved[0] < start[0] && near(moved[0] - start[0], moved[1] - start[1]), "{start:?} -> {moved:?}");
    undo(&mut h);
    assert_eq!(levels(&h), start);
}

/// A second ride in Touch starts from the curve again, and can end at the level the first one left: the linked track or
/// send goes along all the same from its own curve in Touch. In Latch it stayed where the first ride left it.
#[test]
fn linked_controls_go_along_on_a_second_ride() {
    let send = |h: &App, name: &str| track(h, name).mixer.sends[0].as_ref().unwrap().level_db;
    for (sends, latch) in [(false, false), (false, true), (true, false), (true, true)] {
        let (lead, other) = if sends { ("Snare", "Kick") } else { ("Kick", "Snare") };
        let mut h = open(|app| {
            let bus = app.engine.session().busses[0].name.clone();
            app.run("mix.send", json!({"track": "Kick", "slot": 0, "bus": bus, "level_db": -10.0})).unwrap();
            let attributes = if sends { "send_a_level" } else { "volume" };
            app.run("track.group", json!({"tracks": [lead, other], "attributes": [attributes]})).unwrap();
            if sends {
                send_window(app);
            }
            app.run("mix.automation_mode", json!({"tracks": [lead], "mode": "touch"})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [other], "mode": if latch { "latch" } else { "touch" }})).unwrap();
            app.run("transport.play", json!({})).unwrap();
        });
        let levels = |h: &App| [lead, other].map(|t| if sends { send(h, t) } else { track(h, t).mixer.volume_db });
        focus(&mut h, if sends { SEND } else { KICK });
        let start = levels(&h);
        for ride in 1..=2 {
            press(&mut h, Key::ArrowDown);
            let now = levels(&h);
            assert!(near(now[0], start[0] - 1.0) && near(now[1], start[1] - 1.0), "sends {sends}, latch {latch}, ride {ride}: {start:?} -> {now:?}");
            rest(&mut h);
            h.run_steps(10);
        }
    }
}

/// Alt-click resets a fader. Playing in Read or Touch it goes back to its curve: a second reset moves a linked track that is
/// not written along no further. One in Touch goes along with a ride, and stays on its curve when the fader is in Read.
#[test]
fn a_repeated_reset_moves_linked_controls_once() {
    for (sends, mode) in [(false, "read"), (false, "touch"), (true, "read"), (true, "touch")] {
        let (lead, other, touch) = if sends { ("Snare", "Kick", "Bass") } else { ("Kick", "Snare", "Bass") };
        let mut h = open(|app| {
            let bus = app.engine.session().busses[0].name.clone();
            for t in ["Kick", "Bass"] {
                app.run("mix.send", json!({"track": t, "slot": 0, "bus": bus, "level_db": -15.0})).unwrap();
            }
            for t in [lead, other, touch] {
                app.run("mix.volume", json!({"tracks": [t], "db": -15.0})).unwrap();
                app.run("mix.send_level", json!({"track": t, "slot": 0, "db": -15.0})).unwrap();
                let param = if sends { "send_a_level" } else { "volume" };
                if t != other {
                    app.run("automation.set_point", json!({"track": t, "param": param, "at": 0, "value": -6.0})).unwrap();
                }
            }
            let attributes = if sends { "send_a_level" } else { "volume" };
            app.run("track.group", json!({"tracks": [lead, other, touch], "attributes": [attributes]})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [lead], "mode": mode})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [other], "mode": "off"})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [touch], "mode": "touch"})).unwrap();
            if sends {
                send_window(app);
            }
            app.run("transport.play", json!({})).unwrap();
        });
        let level = |h: &App, name: &str| {
            let mixer = track(h, name).mixer;
            if sends { mixer.sends[0].as_ref().unwrap().level_db } else { mixer.volume_db }
        };
        let mut seen = vec![level(&h, other)];
        for _ in 0..2 {
            alt_click(&mut h, if sends { SEND } else { KICK });
            seen.push(level(&h, other));
        }
        assert!(seen[1] > seen[0] && seen[2] == seen[1], "sends {sends}, {mode}: {seen:?}");
        let along = level(&h, touch);
        assert!(near(along, if mode == "read" { -6.0 } else { 0.0 }), "sends {sends}, {mode}: {along}");
    }
}

/// A linked track or send in Touch that has no curve doesn't go back when playback starts, as the reset one does: a reset
/// after that leaves it where the first one took it.
#[test]
fn a_repeated_reset_moves_a_linked_control_without_a_curve_once() {
    for sends in [false, true] {
        let (lead, other) = if sends { ("Snare", "Kick") } else { ("Kick", "Snare") };
        let mut h = open(|app| {
            let bus = app.engine.session().busses[0].name.clone();
            app.run("mix.send", json!({"track": "Kick", "slot": 0, "bus": bus})).unwrap();
            for t in [lead, other] {
                app.run("mix.volume", json!({"tracks": [t], "db": -15.0})).unwrap();
                app.run("mix.send_level", json!({"track": t, "slot": 0, "db": -15.0})).unwrap();
            }
            let attribute = if sends { "send_a_level" } else { "volume" };
            app.run("automation.set_point", json!({"track": lead, "param": if sends { "send_a_level" } else { "volume" }, "at": 0, "value": -6.0}))
                .unwrap();
            app.run("track.group", json!({"tracks": [lead, other], "attributes": [attribute]})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [lead, other], "mode": "touch"})).unwrap();
            if sends {
                send_window(app);
            }
        });
        let mut seen = Vec::new();
        for _ in 0..2 {
            alt_click(&mut h, if sends { SEND } else { KICK });
            let mixer = track(&h, other).mixer;
            seen.push(if sends { mixer.sends[0].as_ref().unwrap().level_db } else { mixer.volume_db });
            for command in ["transport.play", "transport.stop"] {
                h.state_mut().run(command, json!({})).unwrap();
                h.run_steps(3);
            }
        }
        assert!(seen[0] > -15.0 && seen[1] == seen[0], "sends {sends}: {seen:?}");
    }
}

/// A reset to the level a track has stored, with its curve elsewhere: in Touch and Latch the linked track goes along from its
/// own curve; in Read while stopped it stays at its stored level.
#[test]
fn a_reset_to_the_stored_level_takes_linked_tracks_along_in_a_ride_only() {
    for (mode, play) in [("touch", true), ("latch", true), ("touch_latch", true), ("touch", false), ("read", false)] {
        let mut h = open(|app| {
            for t in ["Kick", "Snare"] {
                app.run("mix.volume", json!({"tracks": [t], "db": 0.0})).unwrap();
                app.run("automation.set_point", json!({"track": t, "param": "volume", "at": 0, "value": -6.0})).unwrap();
            }
            app.run("track.group", json!({"tracks": ["Kick", "Snare"], "attributes": ["volume"]})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": ["Kick", "Snare"], "mode": mode})).unwrap();
            if play {
                app.run("transport.play", json!({})).unwrap();
            }
        });
        for reset in 1..=2 {
            alt_click(&mut h, KICK);
            let levels = [kick_level(&h), track(&h, "Snare").mixer.volume_db];
            assert!(near(levels[0], 0.0) && near(levels[1], 0.0), "{mode}, playing {play}, reset {reset}: {levels:?}");
        }
    }
}

/// Assistive technology can ask for a move of two linked faders in one frame, before the automation has the level of the
/// first: the second move starts from the level on screen and takes the first fader along by as much.
#[test]
fn requests_to_two_linked_faders_in_one_frame_keep_their_distance() {
    for mode in ["touch", "latch"] {
        // The second fader already shows -5 dB when it is set to that, and goes on to -4 dB when it is stepped.
        for (action, value, end) in [(Action::SetValue, Some(-5.0), -5.0), (Action::Increment, None, -4.0)] {
            let mut h = open(|app| {
                for t in ["Kick", "Snare"] {
                    app.run("mix.volume", json!({"tracks": [t], "db": -6.0})).unwrap();
                    app.run("automation.set_point", json!({"track": t, "param": "volume", "at": 0, "value": -6.0})).unwrap();
                }
                app.run("track.group", json!({"tracks": ["Kick", "Snare"], "attributes": ["volume"]})).unwrap();
                app.run("mix.automation_mode", json!({"tracks": ["Kick", "Snare"], "mode": mode})).unwrap();
                app.run("transport.play", json!({})).unwrap();
            });
            for (name, action, value) in [(KICK, Action::Increment, None), (SNARE, action, value)] {
                let (target_node, target_tree) = h.get_by_role_and_label(Role::Slider, name).accesskit_node().locate();
                let data = value.map(ActionData::NumericValue);
                h.input_mut().events.push(Event::AccessKitActionRequest(ActionRequest { action, target_node, target_tree, data }));
            }
            h.run_steps(2);
            let levels = [kick_level(&h), track(&h, "Snare").mixer.volume_db];
            assert!(near(levels[0], end) && near(levels[1], end), "{mode}, {action:?}: {levels:?}");
        }
    }
}

/// Kick playing in `mode` with the focus on its fader.
fn playing(mode: &str) -> App {
    let mut h = open(|app| {
        app.run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": mode})).unwrap();
        app.run("transport.play", json!({})).unwrap();
    });
    focus(&mut h, KICK);
    h
}

fn points(h: &App) -> Vec<(i64, f32)> {
    track(h, "Kick").lane(&AutoParam::Volume).map_or(Vec::new(), |lane| lane.points.iter().map(|p| (p.at, p.value)).collect())
}

/// A run of presses is one ride: Touch writes it, goes back to the old curve once the keys rest and writes no more;
/// Latch goes on until Stop. The ride and its automation are one undo step.
#[test]
fn a_run_of_presses_is_written_as_one_ride() {
    for mode in ["touch", "latch"] {
        let mut h = playing(mode);
        let (start, before) = (kick_level(&h), steps(&h));
        assert!(points(&h).is_empty());
        for _ in 0..3 {
            press(&mut h, Key::ArrowDown);
        }
        let low = kick_level(&h);
        let ride = points(&h);
        assert!(ride.iter().any(|p| near(p.1, low)), "{mode}: the ride is written: {ride:?}");
        let dip = ride.iter().position(|p| p.1 < start).unwrap();
        assert!(ride[dip..].windows(2).all(|w| w[1].1 <= w[0].1), "{mode}: held between the presses, it never goes back up: {ride:?}");
        rest(&mut h);
        assert!(h.state().gesture.is_none(), "{mode}: the fader is let go");
        let after = points(&h);
        h.run_steps(6);
        let later = points(&h);
        if mode == "touch" {
            assert_eq!(after, later, "Touch writes no more");
            assert!(near(later.last().unwrap().1, start), "and went back to the level before the ride: {later:?}");
        } else {
            assert!(later.last().unwrap().0 > after.last().unwrap().0, "Latch goes on");
        }
        h.state_mut().run("transport.stop", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(steps(&h), before + 1, "{mode}: the ride is one undo step");
        undo(&mut h);
        assert_eq!((kick_level(&h), points(&h).len()), (start, 0), "{mode}");
    }
}

/// Between two presses the fader is held for the ride under way only: Play or a locate right after a press finds it let go,
/// as after a drag, and Touch and Latch write nothing there. Nor do they when Stop and Play come in one frame, or for a key
/// pressed before Play and still down: only its next step starts a ride.
#[test]
fn a_press_right_before_play_or_a_locate_is_no_ride_there() {
    const THERE: i64 = 480_000;
    for mode in ["touch", "latch"] {
        let mut h = playing(mode);
        h.state_mut().run("transport.stop", json!({})).unwrap();
        h.run_steps(2);
        press(&mut h, Key::ArrowDown);
        h.state_mut().run("transport.play", json!({})).unwrap();
        h.run_steps(20);
        assert_eq!(points(&h), [], "{mode}: Play right after a press");
        press(&mut h, Key::ArrowDown);
        h.state_mut().run("transport.stop", json!({})).unwrap();
        h.state_mut().run("transport.play", json!({})).unwrap();
        h.run_steps(1);
        let ride = points(&h);
        assert!(!ride.is_empty(), "{mode}: the press before Stop is written");
        h.run_steps(20);
        assert_eq!(points(&h), ride, "{mode}: Stop and Play right after a press");
        h.event(key(Key::ArrowDown, true, Modifiers::NONE));
        h.run_steps(1);
        h.state_mut().run("transport.stop", json!({})).unwrap();
        h.state_mut().run("transport.play", json!({})).unwrap();
        h.run_steps(1);
        let ride = points(&h);
        h.run_steps(5);
        assert_eq!(points(&h), ride, "{mode}: Play with the key down");
        h.event(key(Key::ArrowDown, true, Modifiers::NONE));
        h.run_steps(3);
        assert_ne!(points(&h), ride, "{mode}: its repeat is a step");
    }
    let mut h = playing("touch");
    press(&mut h, Key::ArrowDown);
    h.state_mut().run("transport.locate", json!({"at": THERE})).unwrap();
    h.run_steps(20);
    let ride = points(&h);
    assert!(!ride.is_empty() && ride.iter().all(|p| p.0 < THERE), "a locate right after a press: {ride:?}");
}

/// A key held down holds the fader past the rest between two presses, also at the end of its range.
#[test]
fn a_held_key_goes_on_writing_until_it_is_let_go() {
    let mut h = playing("touch");
    h.state_mut().run("mix.volume", json!({"track": "Kick", "db": 12.0})).unwrap();
    h.event(key(Key::ArrowUp, true, Modifiers::NONE));
    rest(&mut h);
    rest(&mut h);
    let held = points(&h);
    h.run_steps(4);
    assert!(points(&h).last().unwrap().0 > held.last().unwrap().0, "still written while it is down");
    h.event(key(Key::ArrowUp, false, Modifiers::NONE));
    rest(&mut h);
    let after = points(&h);
    h.run_steps(6);
    assert_eq!(points(&h), after, "let go");
}

/// A window that draws nothing for a while doesn't let go of a fader whose key is still down.
#[test]
fn a_held_key_holds_the_fader_over_a_long_frame() {
    let mut h = playing("touch");
    let start = kick_level(&h);
    h.event(key(Key::ArrowDown, true, Modifiers::NONE));
    h.run_steps(2);
    h.state_mut().advance_test_clock(std::time::Duration::from_secs(2));
    h.run_steps(8);
    assert!(h.state().gesture.is_some(), "still held");
    assert!(points(&h).last().unwrap().1 < start, "and written where it is: {:?}", points(&h));
    // Nor does a locate that comes in the first frame after it.
    const THERE: i64 = 4_800_000;
    h.state_mut().advance_test_clock(std::time::Duration::from_secs(2));
    h.state_mut().run("transport.locate", json!({"at": THERE})).unwrap();
    h.run_steps(8);
    assert!(points(&h).last().unwrap().0 > THERE, "written on after a locate: {:?}", points(&h));
    // Let go during such a gap, it goes as usual.
    h.state_mut().advance_test_clock(std::time::Duration::from_secs(2));
    h.event(key(Key::ArrowDown, false, Modifiers::NONE));
    h.run_steps(3);
    assert!(h.state().gesture.is_none(), "let go");
    // Let go before the gap, it doesn't outlast it.
    press(&mut h, Key::ArrowDown);
    assert!(h.state().gesture.is_some(), "held for a while after a press");
    h.state_mut().advance_test_clock(std::time::Duration::from_secs(2));
    h.run_steps(1);
    assert!(h.state().gesture.is_none(), "let go in the first frame after the gap");
}

/// An arrow key and Undo in one frame act in the order they came, on the first step of a visit, on a later one and
/// during a ride.
#[test]
fn an_arrow_key_and_undo_in_one_frame_keep_their_order() {
    for (presses, ride) in [(0, false), (1, false), (1, true)] {
        let mut h = if ride { playing("touch") } else { open(|_| {}) };
        focus(&mut h, KICK);
        let (start, before) = (kick_level(&h), steps(&h));
        for _ in 0..presses {
            press(&mut h, Key::ArrowDown);
        }
        h.input_mut().events.extend([key(Key::ArrowDown, true, Modifiers::NONE), key(Key::Z, true, FINE)]);
        h.run_steps(1);
        h.input_mut().events.extend([key(Key::ArrowDown, false, Modifiers::NONE), key(Key::Z, false, FINE)]);
        rest(&mut h);
        assert_eq!((kick_level(&h), steps(&h)), (start, before), "{presses} presses before, ride {ride}: all taken back");
        redo(&mut h);
        assert!(near(kick_level(&h), start - 1.0 - presses as f32), "{presses} presses before, ride {ride}: Redo is kept");
    }
}

/// Nor does a key after that Undo in the same frame make it run before the arrow key.
#[test]
fn a_key_after_an_undo_that_waits_for_an_arrow_key_waits_too() {
    let again = Event::Key { key: Key::Z, physical_key: None, pressed: true, repeat: true, modifiers: FINE };
    for (next, plays) in [(key(Key::Space, true, Modifiers::NONE), true), (again, false)] {
        let mut h = open(|_| {});
        focus(&mut h, KICK);
        let (start, before) = (kick_level(&h), steps(&h));
        h.input_mut().events.extend([key(Key::ArrowDown, true, Modifiers::NONE), key(Key::Z, true, FINE), next.clone()]);
        h.run_steps(1);
        h.input_mut().events.extend([Key::ArrowDown, Key::Z, Key::Space].map(|k| key(k, false, Modifiers::NONE)));
        h.run_steps(2);
        assert_eq!((kick_level(&h), steps(&h)), (start, before), "{next:?}: the step is taken back");
        assert_eq!(h.state().engine.transport.playing, plays, "{next:?}");
        h.state_mut().run("transport.stop", json!({})).unwrap();
        redo(&mut h);
        assert!(kick_level(&h) < start, "{next:?}: Redo is kept");
    }
}

/// Undo right after a press, with the fader still held, takes the ride back whole and leaves Redo.
#[test]
fn undo_during_a_ride_by_keys_keeps_redo() {
    let mut h = playing("touch");
    let (start, before) = (kick_level(&h), steps(&h));
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::ArrowDown);
    let low = kick_level(&h);
    undo(&mut h);
    rest(&mut h);
    assert_eq!((kick_level(&h), points(&h).len(), steps(&h)), (start, 0, before));
    redo(&mut h);
    assert_eq!(kick_level(&h), low);
    assert!(!points(&h).is_empty());
}

/// The mouse takes over from the keys: a fader they held is let go when a button is pressed elsewhere.
#[test]
fn a_mouse_press_lets_go_of_the_fader_the_keys_held() {
    let mut h = playing("touch");
    press(&mut h, Key::ArrowDown);
    assert!(h.state().gesture.is_some());
    let at = h.get_by_role_and_label(Role::Slider, KICK_PAN).rect().center();
    h.event(Event::PointerMoved(at));
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(3);
    assert!(h.state().gesture.is_none(), "the button holds the knob, not the fader");
    let after = points(&h);
    rest(&mut h);
    assert_eq!(points(&h), after);
}

/// A press after a loop wrap is a new ride from the level that plays then, not from where the last round's ride was: with the
/// key let go before the wrap or after it, and when the press comes in the frame of the wrap.
#[test]
fn a_press_after_a_loop_wrap_is_a_new_ride() {
    for (over_wrap, at_wrap) in [(false, false), (true, false), (false, true)] {
        let mut h = playing("touch");
        h.state_mut().run("transport.stop", json!({})).unwrap();
        h.run_steps(2);
        h.state_mut().run("edit.select", json!({"start": 0, "end": 96_000})).unwrap();
        h.state_mut().run("options.loop_playback", json!({"value": true})).unwrap();
        h.state_mut().run("transport.play", json!({})).unwrap();
        let position = |h: &App| h.state().engine.transport.position;
        h.run_steps(2);
        let mut last = position(&h);
        assert!(last < 48_000, "it starts in the loop: {last}");
        // Up to just before the end of the round.
        while position(&h) < 80_000 {
            h.run_steps(1);
            assert!(position(&h) > last, "it plays");
            last = position(&h);
        }
        let start = kick_level(&h);
        if over_wrap {
            h.event(key(Key::ArrowDown, true, Modifiers::NONE));
            h.run_steps(1);
        } else {
            press(&mut h, Key::ArrowDown);
        }
        assert!(position(&h) > last, "pressed before the wrap");
        // A frame is 2,400 samples.
        while position(&h) + 2_400 < 96_000 {
            h.run_steps(1);
        }
        if at_wrap {
            h.event(key(Key::ArrowDown, true, Modifiers::NONE));
        }
        h.run_steps(1);
        assert!(position(&h) < 48_000, "round again");
        h.event(key(Key::ArrowDown, false, Modifiers::NONE));
        // The wrap itself is written first.
        h.run_steps(3);
        let round = position(&h);
        let early = |h: &App| points(h).iter().filter(|p| p.0 >= round && p.0 < 60_000).count();
        let before = early(&h);
        if !at_wrap {
            press(&mut h, Key::ArrowDown);
        }
        h.run_steps(2);
        let case = format!("held over the wrap {over_wrap}, pressed at it {at_wrap}");
        assert!(near(kick_level(&h), start - 1.0), "{case}: {start} -> {}", kick_level(&h));
        assert!(early(&h) > before, "{case}: written after it: {:?}", points(&h));
    }
}
