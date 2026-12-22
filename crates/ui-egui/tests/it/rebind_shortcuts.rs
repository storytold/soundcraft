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

/// Choose a command's row and press `key` there.
fn press_on_row(h: &mut Harness<'_, SoundApp>, id: &str, key: Key) {
    let row = keys_button(h, id);
    h.get_by_label(&row).focus();
    h.run_steps(3);
    press(h, Modifiers::NONE, key);
}

/// Choose a command's row and press Space there: the window waits for its new keys.
fn edit(h: &mut Harness<'_, SoundApp>, id: &str) {
    press_on_row(h, id, Key::Space);
}

#[test]
fn the_window_gives_a_command_the_keys_pressed_after_choosing_it() {
    let mut h = window("Keyboard Shortcuts");
    edit(&mut h, "window.shortcuts");
    assert_eq!(h.state().ui.shortcut_edit.listening, Some("window.shortcuts"));
    press(&mut h, CMD_ALT, Key::K);
    assert_eq!(h.state().ui.shortcut_edit.listening, None, "one press is the shortcut");
    assert_eq!(h.state().ui.shortcuts.shortcut_of("window.shortcuts").as_deref(), Some("Cmd+Alt+K"));
    assert!(h.state().ui.show_shortcuts, "the press that was given did not run anything");
    assert!(h.query_by_label(&keys_button(&h, "window.shortcuts")).is_some(), "the row shows the new keys");
    assert!(h.state().ui.announcement.contains("Cmd+Alt+K") || h.state().ui.announcement.contains("Ctrl+Alt+K"), "and a screen reader hears them");

    // OK closes the window, and the keys now run the command: they open it again.
    click(&mut h, "OK");
    assert!(!h.state().ui.show_shortcuts);
    press(&mut h, CMD_ALT, Key::K);
    assert!(h.state().ui.show_shortcuts);
}

#[test]
fn keys_pressed_while_the_window_waits_run_nothing() {
    let mut h = window("Keyboard Shortcuts");
    edit(&mut h, "window.shortcuts");
    press(&mut h, Modifiers::NONE, Key::Space);
    assert!(!h.state().is_playing(), "Space was taken as the keys offered, not as play");
    let asked = h.state().ui.shortcut_edit.conflict.clone().expect("Space is a command's shortcut already");
    assert_eq!(asked.chord, "Space");
}

#[test]
fn escape_leaves_the_shortcut_as_it_was() {
    let mut h = window("Keyboard Shortcuts");
    edit(&mut h, "window.shortcuts");
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(h.state().ui.shortcut_edit.listening, None);
    assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default());
    assert!(h.state().ui.show_shortcuts, "Escape ended the waiting, not the window");
}

#[test]
fn keys_another_command_has_are_taken_only_when_the_person_says_so() {
    let save = keymap::default_of("session.save").unwrap();
    let (mods, key) = soundcraft_ui_egui::shortcuts::parse(save).unwrap();
    let asking = keymap::label_of("window.shortcuts");
    for (answer, taken) in [(format!("Reset: leave the keys of {asking} as they were"), false), (format!("Resolve: give the keys to {asking}"), true)]
    {
        let mut h = window("Keyboard Shortcuts");
        edit(&mut h, "window.shortcuts");
        press(&mut h, mods, key);
        assert!(h.state().dialogs.open.is_none(), "Save did not run");
        let asked = h.state().ui.shortcut_edit.conflict.clone().expect("the window asks first");
        assert_eq!((asked.command, asked.holder), ("window.shortcuts", "session.save"));
        assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default(), "nothing changed yet");
        assert!(h.state().ui.announcement.contains(&keymap::label_of("session.save")), "the command that has the keys is named");
        assert!(h.query_by_label(&keymap::label_of("session.save")).is_some(), "and it is in the row's Conflict column");

        click(&mut h, &answer);
        assert_eq!(h.state().ui.shortcut_edit.conflict, None);
        assert_eq!(h.state().ui.shortcuts.shortcut_of("window.shortcuts").is_some(), taken, "{answer}");
        assert_eq!(h.state().ui.shortcuts.shortcut_of("session.save").is_none(), taken, "{answer}");
    }
}

#[test]
fn delete_clears_the_chosen_rows_shortcut_and_reset_gives_the_default_back() {
    let mut h = window(&keymap::label_of("session.save"));
    let save = keymap::label_of("session.save");
    press_on_row(&mut h, "session.save", Key::Delete);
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
fn space_on_the_chosen_row_waits_for_its_keys_and_plays_nothing() {
    let mut h = window("Keyboard Shortcuts");
    press_on_row(&mut h, "window.shortcuts", Key::Space);
    assert_eq!(h.state().ui.shortcut_edit.listening, Some("window.shortcuts"));
    assert!(!h.state().is_playing());
}

#[test]
fn cancel_leaves_the_shortcuts_as_they_were_when_the_window_opened_and_ok_keeps_the_changes() {
    for (button, kept) in [("Cancel", false), ("OK", true)] {
        let mut app = demo();
        app.run("ui.shortcut", json!({"command": "session.save", "shortcut": "F9"})).unwrap();
        let opened_with = app.ui.shortcuts.clone();
        app.ui.show_shortcuts = true;
        app.ui.shortcut_edit.search = "Keyboard Shortcuts".to_owned();
        let mut h = harness(app);
        edit(&mut h, "window.shortcuts");
        press(&mut h, CMD_ALT, Key::K);
        assert_ne!(h.state().ui.shortcuts, opened_with);
        click(&mut h, button);
        assert!(!h.state().ui.show_shortcuts, "{button} closes the window");
        assert_eq!(h.state().ui.shortcuts != opened_with, kept, "{button}");
        assert_eq!(h.state().ui.shortcuts.shortcut_of("session.save").as_deref(), Some("F9"), "what was changed before is kept either way");
    }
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
fn the_list_can_be_narrowed_to_one_tag_to_what_was_changed_and_to_the_modifier_keys() {
    let mut app = demo();
    app.ui.show_shortcuts = true;
    app.ui.shortcut_edit.search = "Keyboard Shortcuts".to_owned();
    let mut h = harness(app);
    let shortcuts = keys_button(&h, "window.shortcuts");
    assert!(h.query_by_label(&shortcuts).is_some());

    // One tag: a command of another menu is not listed. A tag in a row chooses it, and lets go of it.
    h.state_mut().ui.shortcut_edit.tag = "File menu".to_owned();
    h.run_steps(3);
    assert!(h.query_by_label(&shortcuts).is_none());
    h.state_mut().ui.shortcut_edit.tag.clear();
    h.run_steps(3);
    h.query_all_by_label("Setup menu").next().expect("the row's tag").click();
    h.run_steps(3);
    assert_eq!(h.state().ui.shortcut_edit.tag, "Setup menu");
    assert!(h.query_by_label(&shortcuts).is_some());

    // Custom: nothing until a shortcut is changed, then that command.
    click(&mut h, "Custom");
    assert!(h.state().ui.shortcut_edit.changed_only);
    assert!(h.query_by_label("No command matches the search.").is_some());
    click(&mut h, "Custom");
    edit(&mut h, "window.shortcuts");
    press(&mut h, CMD_ALT, Key::K);
    click(&mut h, "Custom");
    assert!(h.query_by_label(&keys_button(&h, "window.shortcuts")).is_some());

    // A modifier key: only the shortcuts that use it.
    click(&mut h, "Alt");
    assert!(h.query_by_label(&keys_button(&h, "window.shortcuts")).is_some(), "Cmd+Alt+K has Alt");
    click(&mut h, "Shift");
    assert!(h.query_by_label("No command matches the search.").is_some(), "and no Shift");

    // The cross clears the search and every filter.
    click(&mut h, "Clear the search and the filters");
    let edit = &h.state().ui.shortcut_edit;
    assert!(edit.search.is_empty() && edit.tag.is_empty() && !edit.changed_only && edit.mods == [false; 4]);
}

#[test]
fn search_by_key_lists_the_shortcuts_with_the_key_pressed_and_escape_ends_it() {
    let mut app = demo();
    app.ui.show_shortcuts = true;
    let mut h = harness(app);
    click(&mut h, "Search by Key");
    let (mods, key) = soundcraft_ui_egui::shortcuts::parse(keymap::default_of("session.save").unwrap()).unwrap();
    press(&mut h, mods, key);
    assert!(h.state().dialogs.open.is_none(), "the press ran nothing");
    assert!(h.state().ui.shortcut_edit.mods[3], "the modifier key held is a filter now");
    assert!(h.query_by_label(&keys_button(&h, "session.save")).is_some());
    assert!(h.query_by_label(&keys_button(&h, "session.new")).is_none(), "another key's command is not listed");
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(!h.state().ui.shortcut_edit.by_key);
    assert!(h.state().ui.show_shortcuts);
}

#[test]
fn a_column_title_sorts_the_list_by_it_and_the_other_way_round_the_second_time() {
    let mut app = demo();
    app.ui.show_shortcuts = true;
    let mut h = harness(app);
    assert_eq!(h.state().ui.shortcut_edit.sort, keymap::Sort { column: keymap::Column::Command, descending: false }, "by name to begin with");
    click(&mut h, "Sort by Command");
    assert!(h.state().ui.shortcut_edit.sort.descending);
    click(&mut h, "Sort by Tags");
    assert_eq!(h.state().ui.shortcut_edit.sort, keymap::Sort { column: keymap::Column::Tags, descending: false });
}

/// Off macOS the track height keys are Ctrl+Up and Ctrl+Down, which the registry writes as the Mac Control key.
#[test]
fn a_cleared_track_height_shortcut_runs_nothing_off_macos_either() {
    for os in [egui::os::OperatingSystem::Windows, egui::os::OperatingSystem::Nix, egui::os::OperatingSystem::Mac] {
        let ctx = egui::Context::default();
        ctx.set_os(os);
        let mut app = demo();
        let ctrl = if os == egui::os::OperatingSystem::Mac { Modifiers::CTRL } else { Modifiers { ctrl: true, command: true, ..Modifiers::NONE } };
        let press = |app: &mut SoundApp| {
            let keys =
                [true, false].map(|pressed| egui::Event::Key { key: Key::ArrowUp, physical_key: None, pressed, repeat: false, modifiers: ctrl });
            let events = [egui::Event::ModifiersChanged(ctrl)].into_iter().chain(keys).collect();
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| soundcraft_ui_egui::shortcuts::handle(app, ui.ctx()))
                .textures_delta
                .clear();
        };
        let track = app.engine.session().tracks[0].id;
        app.run("edit.select", json!({"tracks": [track]})).unwrap();
        let height = |app: &SoundApp| app.engine.session().tracks[0].height;
        let before = height(&app);
        press(&mut app);
        let taller = height(&app);
        assert_ne!(taller, before, "{os:?}: Ctrl+Up makes the track taller by default");
        app.run("ui.shortcut", json!({"command": "track.height_up", "shortcut": null})).unwrap();
        keymap::sync(&app.ui.shortcuts);
        press(&mut app);
        assert_eq!(height(&app), taller, "{os:?}: cleared, Ctrl+Up changes no height");
    }
}

/// Windows' older clipboard chords can be given to a command like any other keys.
#[test]
fn an_older_clipboard_chord_can_be_given_away_on_windows() {
    let ctx = egui::Context::default();
    ctx.set_os(egui::os::OperatingSystem::Windows);
    let mut app = demo();
    app.run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": "Shift+Insert"})).unwrap();
    keymap::sync(&app.ui.shortcuts);
    let keys =
        [true, false].map(|pressed| egui::Event::Key { key: Key::Insert, physical_key: None, pressed, repeat: false, modifiers: Modifiers::SHIFT });
    let events = [egui::Event::ModifiersChanged(Modifiers::SHIFT)].into_iter().chain(keys).collect();
    ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| soundcraft_ui_egui::shortcuts::handle(&mut app, ui.ctx()))
        .textures_delta
        .clear();
    assert!(app.ui.show_shortcuts, "Shift+Insert opens the window it was given to");
    assert!(!app.engine.can_undo(), "and pastes nothing");
}

/// A command that needs a choice (which tool, which rating) cannot run from one shortcut, so its keys stay.
#[test]
fn a_command_that_needs_a_choice_is_refused_and_keeps_its_keys() {
    let mut app = demo();
    for id in ["edit.tool", "clip.rating"] {
        let refused = app.run("ui.shortcut", json!({"command": id, "shortcut": "K"})).unwrap_err();
        assert!(refused.contains("fixed"), "{id}: {refused}");
        assert!(!app.ui.shortcuts.is_changed(id));
    }
    let mut h = harness(app);
    press(&mut h, Modifiers::NONE, Key::F8);
    let tool = h.state().engine.session().edit.tool;
    press(&mut h, Modifiers::NONE, Key::K);
    assert_eq!(h.state().engine.session().edit.tool, tool, "K picks no tool");
    assert!(!h.state().ui.status.contains("bad parameters"), "and nothing fails: {}", h.state().ui.status);
}
