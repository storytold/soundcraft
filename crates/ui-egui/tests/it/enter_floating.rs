//! A floating tool window that a key opened is one Tab away, and gives the focus back when it closes.

use egui::{Key, LayerId, Modifiers, vec2};
use egui_kittest::Harness;
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

type App = Harness<'static, SoundApp>;

fn harness() -> App {
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default()),
        );
    h.run_steps(4);
    h
}

fn press(h: &mut App, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(4);
}

fn focus_layer(h: &App) -> Option<LayerId> {
    h.ctx.memory(|m| m.focused()).and_then(|id| h.ctx.read_response(id)).map(|r| r.layer_id)
}

fn cursor(h: &App) -> i64 {
    h.state().engine.session().edit.selection.start
}

#[test]
fn tab_goes_into_the_tool_window_a_key_just_opened_and_escape_back() {
    let mut h = harness();
    let (session, at) = (focus_layer(&h), cursor(&h));
    assert!(session.is_some(), "the timeline has the focus");
    press(&mut h, Modifiers::ALT, Key::Equals);
    assert!(h.state().ui.show_event_list, "the key opened the MIDI Event List");
    assert_eq!(focus_layer(&h), session, "opening it takes no focus, so Play and the single keys still work");
    press(&mut h, Modifiers::NONE, Key::Tab);
    let window = focus_layer(&h);
    assert_ne!(window, session, "Tab goes into the window");
    assert_eq!(cursor(&h), at, "and not to the next clip");
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_eq!(focus_layer(&h), window, "the next Tab goes on in it");
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(!h.state().ui.show_event_list, "Escape closes it");
    assert_eq!(focus_layer(&h), session, "and the timeline has the focus again");
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_ne!(cursor(&h), at, "where Tab goes to the next clip");
}

#[test]
fn tab_stays_with_the_timeline_when_no_key_opened_the_window_or_another_key_came_after() {
    for by_key in [false, true] {
        let mut h = harness();
        let (session, at) = (focus_layer(&h), cursor(&h));
        if by_key {
            press(&mut h, Modifiers::ALT, Key::Equals);
            press(&mut h, Modifiers::NONE, Key::Q);
        } else {
            h.state_mut().run("window.event_list", json!({})).unwrap();
            h.run_steps(4);
        }
        assert!(h.state().ui.show_event_list);
        press(&mut h, Modifiers::NONE, Key::Tab);
        assert_eq!(focus_layer(&h), session, "opened by a key: {by_key}");
        assert_ne!(cursor(&h), at, "Tab goes to the next clip, opened by a key: {by_key}");
    }
}

#[test]
fn tab_goes_into_strip_silence_which_leaves_the_session_usable() {
    let mut h = harness();
    h.state_mut().run("edit.select_all", json!({})).unwrap();
    press(&mut h, Modifiers::COMMAND, Key::U);
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"));
    let session = h.ctx.layer_id_at(egui::pos2(900.0, 900.0));
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert!(focus_layer(&h).is_some_and(|layer| Some(layer) != session), "Tab goes into the window");
}

#[test]
fn preferences_holds_the_focus_until_it_closes() {
    let mut h = harness();
    let session = focus_layer(&h);
    h.state_mut().run("setup.preferences", json!({})).unwrap();
    h.run_steps(4);
    let window = focus_layer(&h);
    assert!(window.is_some() && window != session, "Preferences opens with the focus inside");
    let focused = |h: &App| h.ctx.memory(|m| m.focused());
    let ok = focused(&h);
    let mut been = std::collections::HashSet::new();
    while been.insert(focused(&h)) {
        press(&mut h, Modifiers::NONE, Key::Tab);
        assert_eq!(focus_layer(&h), window, "Tab stays in the window after {} controls", been.len());
    }
    assert!(focused(&h) == ok && been.len() > 4, "Tab goes round all of it, not through {} controls", been.len());
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(!h.state().ui.show_preferences, "Escape closes it");
    assert_eq!(focus_layer(&h), session, "the session has the focus again");
}
