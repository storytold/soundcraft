//! Shortcuts a person changes (#2080): the keys run the command they were given, before the
//! defaults and the keys with a meaning of their own, and a cleared shortcut runs nothing.

use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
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

/// The demo with the Keyboard Shortcuts window open and its list narrowed to `search`.
fn window(search: &str) -> Harness<'static, SoundApp> {
    let mut app = demo();
    app.ui.show_shortcuts = true;
    app.ui.shortcut_edit.search = search.to_owned();
    harness(app)
}

/// The name of a command's keys button: the command, then the keys it has.
fn keys_button(h: &Harness<'_, SoundApp>, id: &str) -> String {
    let keys =
        h.state().ui.shortcuts.shortcut_of(id).map_or_else(|| "None".to_owned(), |s| soundcraft_ui_egui::shortcuts::display_shortcut(&s, false));
    format!("{}, shortcut: {keys}", keymap::label_of(id))
}

fn click(h: &mut Harness<'_, SoundApp>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

#[test]
fn the_window_gives_a_command_the_keys_pressed_after_choosing_it() {
    let mut h = window("Keyboard Shortcuts");
    let button = keys_button(&h, "window.shortcuts");
    click(&mut h, &button);
    assert_eq!(h.state().ui.shortcut_edit.listening, Some("window.shortcuts"));
    press(&mut h, CMD_ALT, Key::K);
    assert_eq!(h.state().ui.shortcut_edit.listening, None, "one press is the shortcut");
    assert_eq!(h.state().ui.shortcuts.shortcut_of("window.shortcuts").as_deref(), Some("Cmd+Alt+K"));
    assert!(h.state().ui.show_shortcuts, "the press that was given did not run anything");
    assert!(h.query_by_label(&keys_button(&h, "window.shortcuts")).is_some(), "the row shows the new keys");
    assert!(h.state().ui.announcement.contains("Cmd+Alt+K") || h.state().ui.announcement.contains("Ctrl+Alt+K"), "and a screen reader hears them");

    // The keys now run the command: they close the window they were set in.
    press(&mut h, CMD_ALT, Key::K);
    assert!(!h.state().ui.show_shortcuts);
}

#[test]
fn keys_pressed_while_the_window_waits_run_nothing() {
    let mut h = window("Keyboard Shortcuts");
    let button = keys_button(&h, "window.shortcuts");
    click(&mut h, &button);
    press(&mut h, Modifiers::NONE, Key::Space);
    assert!(!h.state().is_playing(), "Space was taken as the keys offered, not as play");
    let asked = h.state().ui.shortcut_edit.conflict.clone().expect("Space is a command's shortcut already");
    assert_eq!(asked.chord, "Space");
}

#[test]
fn escape_leaves_the_shortcut_as_it_was() {
    let mut h = window("Keyboard Shortcuts");
    let button = keys_button(&h, "window.shortcuts");
    click(&mut h, &button);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(h.state().ui.shortcut_edit.listening, None);
    assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default());
    assert!(h.state().ui.show_shortcuts, "Escape ended the waiting, not the window");
}

#[test]
fn keys_another_command_has_are_taken_only_when_the_person_says_so() {
    let save = keymap::default_of("session.save").unwrap();
    let (mods, key) = soundcraft_ui_egui::shortcuts::parse(save).unwrap();
    for (answer, taken) in [("Keep", false), ("Replace", true)] {
        let mut h = window("Keyboard Shortcuts");
        let button = keys_button(&h, "window.shortcuts");
        click(&mut h, &button);
        press(&mut h, mods, key);
        assert!(h.state().dialogs.open.is_none(), "Save did not run");
        let asked = h.state().ui.shortcut_edit.conflict.clone().expect("the window asks first");
        assert_eq!((asked.command, asked.holder), ("window.shortcuts", "session.save"));
        assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default(), "nothing changed yet");
        assert!(h.state().ui.announcement.contains(&keymap::label_of("session.save")), "the command that has the keys is named");

        click(&mut h, answer);
        assert_eq!(h.state().ui.shortcut_edit.conflict, None);
        assert_eq!(h.state().ui.shortcuts.shortcut_of("window.shortcuts").is_some(), taken, "{answer}");
        assert_eq!(h.state().ui.shortcuts.shortcut_of("session.save").is_none(), taken, "{answer}");
    }
}

#[test]
fn clear_and_reset_in_the_window() {
    let mut h = window(&keymap::label_of("session.save"));
    let save = keymap::label_of("session.save");
    click(&mut h, &format!("Clear the shortcut of {save}"));
    assert_eq!(h.state().ui.shortcuts.shortcut_of("session.save"), None);
    assert!(h.query_by_label(&keys_button(&h, "session.save")).is_some(), "the row shows no shortcut");
    click(&mut h, &format!("Reset the shortcut of {save}"));
    assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default());

    h.state_mut().run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": "Cmd+Alt+K"})).unwrap();
    h.state_mut().run("ui.shortcut", json!({"command": "session.save", "shortcut": null})).unwrap();
    h.run_steps(3);
    click(&mut h, "Reset All");
    assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default());
}

#[test]
fn the_search_finds_a_command_by_name_or_by_keys_and_lists_those_without_a_shortcut() {
    let h = window("Keyboard Shortcuts");
    assert!(h.query_by_label(&keys_button(&h, "window.shortcuts")).is_some(), "a command with no shortcut is listed");
    assert!(h.query_by_label(&keys_button(&h, "session.save")).is_none());

    let save = keymap::default_of("session.save").unwrap();
    let h = window(&soundcraft_ui_egui::shortcuts::display_shortcut(save, false));
    assert!(h.query_by_label(&keys_button(&h, "session.save")).is_some(), "found by its keys");

    let h = window("no command is called this");
    assert!(h.query_by_label("No command matches the search.").is_some());
}

#[test]
fn the_list_is_under_menu_headings_and_can_be_narrowed_to_one_menu_or_to_what_was_changed() {
    let mut app = demo();
    app.ui.show_shortcuts = true;
    let mut h = harness(app);
    assert_eq!(h.query_all_by_label("File").count(), 2, "the menu bar's File and the heading of its commands");
    assert!(h.query_by_label(&keys_button(&h, "session.save")).is_some());

    // One menu: a command of another menu is not listed.
    h.state_mut().ui.shortcut_edit.search = "Keyboard Shortcuts".to_owned();
    h.state_mut().ui.shortcut_edit.area = "Setup".to_owned();
    h.run_steps(3);
    assert!(h.query_by_label(&keys_button(&h, "window.shortcuts")).is_some());
    h.state_mut().ui.shortcut_edit.area = "File".to_owned();
    h.run_steps(3);
    assert!(h.query_by_label(&keys_button(&h, "window.shortcuts")).is_none());
    h.state_mut().ui.shortcut_edit.search.clear();

    // Changed only: nothing until a shortcut is changed, then that command.
    h.state_mut().ui.shortcut_edit.area.clear();
    h.state_mut().ui.shortcut_edit.changed_only = true;
    h.run_steps(3);
    assert!(h.query_by_label("No command matches the search.").is_some());
    let button = "Changed";
    click(&mut h, button);
    let keys = keys_button(&h, "window.shortcuts");
    h.state_mut().ui.shortcut_edit.search = "Keyboard Shortcuts".to_owned();
    h.run_steps(3);
    click(&mut h, &keys);
    press(&mut h, CMD_ALT, Key::K);
    h.state_mut().ui.shortcut_edit.search.clear();
    click(&mut h, button);
    assert!(h.state().ui.shortcut_edit.changed_only);
    assert!(h.query_by_label(&keys_button(&h, "window.shortcuts")).is_some());
    assert!(h.query_by_label(&keys_button(&h, "session.save")).is_none());
}
