//! Shortcuts a person changes (#2080): the keys run the command they were given, before the
//! defaults and the keys with a meaning of their own, and a cleared shortcut runs nothing.

use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, keymap};

fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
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

fn demo() -> SoundApp {
    SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default())
}

fn press(h: &mut Harness<'_, SoundApp>, mods: Modifiers, key: Key) {
    h.key_press_modifiers(mods, key);
    h.run_steps(3);
}

const CMD_ALT: Modifiers = Modifiers { alt: true, ctrl: false, shift: false, mac_cmd: false, command: true };

#[test]
fn a_command_runs_from_the_keys_it_was_given() {
    let mut app = demo();
    assert_eq!(keymap::default_of("window.shortcuts"), None, "the test wants a command with no shortcut of its own");
    let r = app.run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": "Cmd+Alt+K"})).unwrap();
    assert_eq!(r, json!({"command": "window.shortcuts", "shortcut": "Cmd+Alt+K", "default": null, "changed": true, "replaced": null}));
    let mut h = harness(app);
    assert!(!h.state().ui.show_shortcuts);
    press(&mut h, CMD_ALT, Key::K);
    assert!(h.state().ui.show_shortcuts, "Cmd+Alt+K opens the window it was given to");
}

#[test]
fn keys_taken_from_another_command_run_the_new_one_only() {
    let mut app = demo();
    let save = keymap::default_of("session.save").unwrap();
    let r = app.run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": save})).unwrap();
    assert_eq!(r["replaced"], "session.save", "the command that had the keys is named");
    assert_eq!(app.run("ui.shortcut", json!({"command": "session.save"})).unwrap()["shortcut"], json!(null), "and shows none now");
    let mut h = harness(app);
    let (mods, key) = soundcraft_ui_egui::shortcuts::parse(save).unwrap();
    press(&mut h, mods, key);
    assert!(h.state().ui.show_shortcuts, "the keys open the window");
    assert!(h.state().dialogs.open.is_none(), "and Save did not run: it would ask where to save the demo");

    h.state_mut().run("ui.shortcut", json!({"command": "window.shortcuts", "reset": true})).unwrap();
    assert_eq!(h.state_mut().run("ui.shortcut", json!({"command": "session.save"})).unwrap()["shortcut"], json!(save), "reset gives them back");
}

#[test]
fn a_key_with_a_meaning_of_its_own_can_be_given_to_a_command() {
    let mut app = demo();
    app.run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": "Space"})).unwrap();
    let mut h = harness(app);
    press(&mut h, Modifiers::NONE, Key::Space);
    assert!(h.state().ui.show_shortcuts, "Space opens the window");
    assert!(!h.state().is_playing(), "and does not play");
}

#[test]
fn a_cleared_shortcut_runs_nothing() {
    let mut app = demo();
    let mix = keymap::default_of("window.mix").unwrap();
    let (mods, key) = soundcraft_ui_egui::shortcuts::parse(mix).unwrap();
    let mut h = harness(demo());
    let before = h.state().ui.window;
    press(&mut h, mods, key);
    assert_ne!(h.state().ui.window, before, "by default the keys change the window");

    app.run("ui.shortcut", json!({"command": "window.mix", "shortcut": null})).unwrap();
    // Toggle Mix/Edit has the same keys by default: it is cleared too, or it would answer them.
    app.run("ui.shortcut", json!({"command": "window.toggle_mix_edit", "shortcut": null})).unwrap();
    let mut h = harness(app);
    let before = h.state().ui.window;
    press(&mut h, mods, key);
    assert_eq!(h.state().ui.window, before, "cleared, they change nothing");
}

#[test]
fn the_changes_are_part_of_the_saved_ui_state() {
    let mut app = demo();
    app.run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": "Cmd+Alt+K"})).unwrap();
    let saved = serde_json::to_value(&app.ui).unwrap();
    assert_eq!(saved["shortcuts"], json!({"window.shortcuts": ["Cmd+Alt+K"]}));

    let mut fresh = demo();
    fresh.run("ui.set", json!({"shortcuts": saved["shortcuts"]})).unwrap();
    let mut h = harness(fresh);
    press(&mut h, CMD_ALT, Key::K);
    assert!(h.state().ui.show_shortcuts, "a state read back has the shortcut");
}

#[test]
fn what_cannot_be_a_shortcut_is_refused_and_changes_nothing() {
    let mut app = demo();
    for bad in [
        json!({"command": "no.such_command", "shortcut": "F9"}),
        json!({"command": "session.save", "shortcut": "F1-F4"}),
        json!({"command": "session.save", "shortcut": 7}),
        json!({"shortcut": "F9"}),
        json!({"command": "session.save", "shortcut": "F9", "reset": true}),
        json!({"command": "session.save", "reset": "yes"}),
    ] {
        assert!(app.run("ui.shortcut", bad.clone()).is_err(), "{bad} accepted");
    }
    assert_eq!(app.ui.shortcuts, keymap::Rebinds::default());
}
