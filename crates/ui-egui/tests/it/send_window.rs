//! A send's level opens its Send window, as in Pro Tools: a fader with Alt-click for 0 dB, moved to
//! another send by clicking that send's level, closed by clicking the same one again. Creating a send
//! opens it too.

use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness() -> (Harness<'static, SoundApp>, soundcraft_model::TrackId) {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    let vox = engine.session().tracks[0].id;
    for (slot, bus) in [(0, "Verb"), (1, "Delay")] {
        engine.execute("mix.new_bus", &json!({"name": bus})).unwrap();
        engine.execute("mix.send", &json!({"track": vox.0, "slot": slot, "bus": bus, "level_db": -10.0})).unwrap();
    }
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.window = MainWindow::Mix;
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1400.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    (h, vox)
}

fn level(h: &Harness<SoundApp>, slot: usize) -> f32 {
    h.state().engine.session().tracks[0].mixer.sends[slot].as_ref().unwrap().level_db
}

fn press(h: &mut Harness<SoundApp>, at: Pos2, pressed: bool, modifiers: Modifiers) {
    h.event(Event::ModifiersChanged(modifiers));
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers });
    h.step();
}

/// A send's level opens its window; Alt-click resets the fader to 0 dB, dragging reaches −∞, and clicking the
/// same send again closes the window.
#[test]
fn a_sends_level_opens_its_send_window() {
    let (mut h, vox) = harness();
    h.get_by_label("Verb, Send A level for Vox").click();
    h.run_steps(3);
    assert_eq!(h.state().ui.send_window, Some((vox, 0)));
    assert!(h.query_by_label_contains("Vox · Send A").is_some());

    let fader = h.get_by_label("Send level").rect();
    h.hover_at(fader.center());
    press(&mut h, fader.center(), true, Modifiers::ALT);
    press(&mut h, fader.center(), false, Modifiers::ALT);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
    assert_eq!(level(&h, 0), 0.0, "Alt-click on the fader gives 0 dB");

    press(&mut h, fader.center(), true, Modifiers::NONE);
    for dy in [10.0, 60.0, 150.0, 300.0] {
        h.hover_at(fader.center() + vec2(0.0, dy));
        h.step();
    }
    press(&mut h, fader.center() + vec2(0.0, 300.0), false, Modifiers::NONE);
    assert_eq!(level(&h, 0), -144.0, "the fader goes down to −∞");
    assert_eq!(level(&h, 1), -10.0);

    h.get_by_label("Delay, Send B level for Vox").click();
    h.run_steps(3);
    assert_eq!(h.state().ui.send_window, Some((vox, 1)), "another send's level moves the window there");
    assert!(h.query_by_label_contains("Vox · Send B").is_some());
    h.get_by_label("Delay, Send B level for Vox").click();
    h.run_steps(3);
    assert_eq!(h.state().ui.send_window, None, "clicking the same send again closes it");
    assert!(h.query_by_label_contains("Vox · Send").is_none());
}

/// Creating a send opens its Send window, so the new send's fader is on screen right away (#1269). The
/// window moves there from the send it was showing, and undoing the new send closes it.
#[test]
fn a_new_send_shows_its_fader_at_once() {
    let (mut h, vox) = harness();
    h.get_by_label("Verb, Send A level for Vox").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Vox · Send A").is_some());

    h.get_by_label("c, Send C for Vox").click();
    h.run_steps(3);
    // Send A's own "Verb" label is on screen too, so pick the menu's button.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Verb").click();
    h.run_steps(3);
    assert!(h.state().engine.session().tracks[0].mixer.sends[2].is_some(), "send C was created");
    assert_eq!(h.state().ui.send_window, Some((vox, 2)));
    assert!(h.query_by_label_contains("Vox · Send C").is_some(), "the window shows the new send");
    assert!(h.query_by_label_contains("Vox · Send A").is_none(), "and no longer send A");
    assert!(h.query_by_label("Send level").is_some(), "the new send's fader is on screen");

    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    h.run_steps(3);
    assert!(h.state().engine.session().tracks[0].mixer.sends[2].is_none(), "the send was undone");
    assert_eq!(h.state().ui.send_window, None, "undoing the send closes its window");
    assert!(h.query_by_label_contains("Vox · Send").is_none());
}

/// Escape first closes a send menu or cancels level typing, then a further Escape closes the send window.
#[test]
fn escape_closes_the_send_window_after_menus_and_typing() {
    let (mut h, vox) = harness();
    h.get_by_label("Verb, Send A level for Vox").click();
    h.run_steps(3);

    // A right-click menu on top takes the first Escape.
    let at = h.get_by_label("Verb, Send A level for Vox").rect().center();
    h.hover_at(at);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
    }
    h.run_steps(3);
    // The window's own PRE toggle is a button labelled "Pre-fader"; the menu's is a checkbox.
    assert!(h.query_by_role_and_label(egui::accesskit::Role::CheckBox, "Pre-fader").is_some(), "the send's options menu is open");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::CheckBox, "Pre-fader").is_none());
    assert_eq!(h.state().ui.send_window, Some((vox, 0)), "that Escape only closed the menu");

    // So does typing a level in the window.
    let fader = h.get_by_label("Send level").rect();
    let field = egui::pos2(fader.center().x, fader.max.y + 10.0);
    h.hover_at(field);
    press(&mut h, field, true, Modifiers::NONE);
    press(&mut h, field, false, Modifiers::NONE);
    h.run_steps(3);
    assert!(h.state().ui.send_window.is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().ui.send_window, Some((vox, 0)), "that Escape only cancelled the typing");

    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().ui.send_window, None);
    assert_eq!(level(&h, 0), -10.0);
}

/// #2017: on a used send, a click on the name opens the send's fader, and a click on the letter
/// opens the menu to change or remove the send. Both are pointer clicks inside the slot, so the
/// test holds whichever widget the slot is split into.
#[test]
fn a_sends_name_opens_its_fader_and_its_letter_its_menu() {
    let (mut h, vox) = harness();
    // Each control's name starts with the text it shows: the letter "a", and the destination "Verb".
    for (shows, control) in [("a", "Send A for Vox"), ("Verb", "Send A level for Vox")] {
        let names: Vec<String> = h.query_all_by_label_contains(control).filter_map(|n| n.accesskit_node().label()).collect();
        assert_eq!(names.len(), 1, "one {control} control, found {names:?}");
        assert!(names[0].starts_with(shows), "{:?} should start with the visible {shows:?}", names[0]);
    }
    let slot = h.get_by_label("a, Send A for Vox").rect().union(h.get_by_label("Verb, Send A level for Vox").rect());
    let (name, letter) = (slot.center(), egui::pos2(slot.min.x + 4.0, slot.center().y));
    let click = |h: &mut Harness<SoundApp>, at: Pos2| {
        h.hover_at(at);
        press(h, at, true, Modifiers::NONE);
        press(h, at, false, Modifiers::NONE);
        h.run_steps(3);
    };

    click(&mut h, name);
    assert_eq!(h.state().ui.send_window, Some((vox, 0)), "the name opens send A's fader");
    assert!(h.query_by_label("Remove send").is_none(), "and no menu");
    click(&mut h, name);
    assert_eq!(h.state().ui.send_window, None, "a second click closes it, as on the level icon");

    click(&mut h, letter);
    assert!(h.query_by_label("Remove send").is_some(), "the letter opens the change/remove menu");
    assert_eq!(h.state().ui.send_window, None, "and not the fader");
}

/// The mixer pans a mono track's send and leaves the channels of a wider one where they are. So a stereo track's send
/// has its pan off, in the Send window and in the send's options menu, and says why, to a screen reader too.
#[test]
fn only_a_mono_tracks_send_has_a_pan_to_turn() {
    let role = egui::accesskit::Role::Slider;
    let says_why = |pan: &egui_kittest::Node<'_>| pan.accesskit_node().description().is_some_and(|d| d.starts_with("Only a mono track's send"));
    for (format, on) in [("mono", true), ("stereo", false)] {
        let (mut h, vox) = harness();
        h.state_mut().engine.execute("track.change_width", &json!({"tracks": [vox.0], "format": format})).unwrap();
        h.get_by_label("Verb, Send A level for Vox").click();
        h.run_steps(3);
        let knob = h.get_by_role_and_label(role, "Send pan (drag; double-click centres)");
        let at = knob.rect().center();
        assert_eq!(!knob.accesskit_node().is_disabled(), on, "{format}: the Send window's pan");
        assert_eq!(says_why(&knob), !on, "{format}: the Send window's pan");
        h.hover_at(at);
        h.run_steps(60);
        assert_eq!(h.query_by_label_contains("Only a mono track's send").is_some(), !on, "{format}: the reason shows on hover");

        let slot = h.get_by_label("Verb, Send A level for Vox").rect().center();
        h.hover_at(slot);
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos: slot, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        }
        h.run_steps(3);
        let slider = h.get_by_role_and_label(role, "Pan");
        assert_eq!(!slider.accesskit_node().is_disabled(), on, "{format}: the options menu's pan");
        assert_eq!(says_why(&slider), !on, "{format}: the options menu's pan");
        let number = h.query_by_role_and_label(egui::accesskit::Role::SpinButton, "Pan");
        assert_eq!(number.is_some(), on, "{format}: the slider's number box, which doesn't say why");
    }
}

/// Ctrl is held for a fine drag of the pan when the track gets wider, as an agent can make it: the pan stays as it is stored.
#[test]
fn a_fine_drag_of_the_pan_ends_when_the_track_is_no_longer_mono() {
    let (mut h, vox) = harness();
    let pan = |h: &Harness<SoundApp>| h.state().engine.session().track(vox).unwrap().mixer.sends[0].as_ref().unwrap().pan;
    let slot = h.get_by_label("Verb, Send A level for Vox").rect().center();
    h.hover_at(slot);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: slot, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
    }
    h.run_steps(3);
    let rail = h.get_by_role_and_label(egui::accesskit::Role::Slider, "Pan").rect().center();
    let drag_to = |h: &mut Harness<SoundApp>, x: f32| {
        h.hover_at(rail + vec2(x, 0.0));
        h.step();
        pan(h)
    };
    h.event(Event::ModifiersChanged(Modifiers::COMMAND));
    drag_to(&mut h, 0.0);
    h.event(Event::PointerButton { pos: rail, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::COMMAND });
    let (before, stored) = (drag_to(&mut h, 20.0), drag_to(&mut h, 30.0));
    assert!(stored > before, "the drag moves the pan while the track is mono: {before} to {stored}");
    h.state_mut().engine.execute("track.change_width", &json!({"tracks": [vox.0], "format": "stereo"})).unwrap();
    assert_eq!([drag_to(&mut h, 40.0), drag_to(&mut h, 50.0)], [stored; 2]);
}
