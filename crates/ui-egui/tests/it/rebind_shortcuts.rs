//! Shortcuts a person changes (#2080): the keys run the command they were given, before the
//! defaults and the keys with a meaning of their own, and a cleared shortcut runs nothing.

use egui::accesskit::Role;
use egui::os::OperatingSystem;
use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use serde_json::json;
use soundcraft_engine::file_access::AutomationRoots;
use soundcraft_ui_egui::control::AgentScope;
use soundcraft_ui_egui::{ControlRequest, Services, SoundApp, keymap, windows};

pub(crate) fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    // SoundCraft's own theme is in force before the first click, as in the app: its buttons have another width.
    let ctx = h.ctx.clone();
    h.state_mut().before_input(&ctx, &egui::RawInput::default());
    h.run_steps(3);
    h
}

pub(crate) fn demo() -> SoundApp {
    SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default())
}

pub(crate) fn press(h: &mut Harness<'_, SoundApp>, mods: Modifiers, key: Key) {
    h.key_press_modifiers(mods, key);
    h.run_steps(3);
}

pub(crate) const CMD_ALT: Modifiers = Modifiers { alt: true, ctrl: false, shift: false, mac_cmd: false, command: true };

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
    let of_save = |h: &mut Harness<'_, SoundApp>, p: serde_json::Value| h.state_mut().run("ui.shortcut", p).unwrap()["shortcut"].clone();
    assert_eq!(of_save(&mut h, json!({"command": "session.save"})), json!(null), "Save has none until it is reset itself");
    assert_eq!(of_save(&mut h, json!({"command": "session.save", "reset": true})), json!(save));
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

/// While the Clip List has the Keyboard Focus a letter is the list's, also one that was given to a command.
#[test]
fn a_letter_given_to_a_command_types_into_the_list_that_has_the_keyboard_focus() {
    let mut app = demo();
    app.ui.show_clip_list = true;
    app.run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": "K"})).unwrap();
    app.run("options.keyboard_focus", json!({"focus": "clips"})).unwrap();
    let mut h = harness(app);
    press(&mut h, Modifiers::NONE, Key::K);
    assert!(!h.state().ui.show_shortcuts, "K is typed into the list");
    h.state_mut().run("options.keyboard_focus", json!({"focus": "none"})).unwrap();
    h.run_steps(3);
    press(&mut h, Modifiers::NONE, Key::K);
    assert!(h.state().ui.show_shortcuts, "and runs its command once the list lets go");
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
    app.run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": "Cmd+Alt+K"})).unwrap();
    let changes = app.ui.shortcuts.clone();
    for bad in [
        json!({"command": "no.such_command", "shortcut": "F9"}),
        json!({"command": "session.save", "shortcut": "F1-F4"}),
        json!({"command": "session.save", "shortcut": 7}),
        json!({"shortcut": "F9"}),
        json!({"command": "session.save", "shortcut": "F9", "reset": true}),
        json!({"command": "session.save", "reset": "yes"}),
        json!({"command": 7, "reset": true}),
        json!({"command": null, "reset": true}),
        json!({"command": ["session.save"], "reset": true}),
    ] {
        assert!(app.run("ui.shortcut", bad.clone()).is_err(), "{bad} accepted");
        assert_eq!(app.ui.shortcuts, changes, "{bad}");
    }
}

/// `app` with the Keyboard Shortcuts dialog open and its list narrowed to the command `id`.
pub(crate) fn dialog(mut app: SoundApp, id: &str) -> Harness<'static, SoundApp> {
    app.ui.show_shortcuts = true;
    let mut h = harness(app);
    search(&mut h, id);
    h
}

fn search(h: &mut Harness<'_, SoundApp>, text: &str) {
    set_field(h, "search", text);
}

fn set_field(h: &mut Harness<'_, SoundApp>, field: &str, value: &str) {
    let ctx = h.ctx.clone();
    let host = &mut h.state_mut().framework_dialogs;
    let open = host.open_dialogs();
    let id = open.iter().find(|d| d.key.as_deref() == Some("shortcuts")).expect("the dialog is on the dialog host").id;
    host.set_json_field(&ctx, id, field, json!(value)).unwrap();
    h.run_steps(3);
}

/// The name of the cell that shows a command's shortcut and, chosen, waits for a new one.
fn cell(h: &Harness<'_, SoundApp>, id: &str) -> String {
    let keys =
        h.state().ui.shortcuts.shortcut_of(id).map_or_else(|| "None".to_owned(), |s| soundcraft_ui_egui::shortcuts::display_shortcut(&s, false));
    format!("{}: {keys}", keymap::label_of(id))
}

pub(crate) fn click(h: &mut Harness<'_, SoundApp>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(4);
}

/// Choose a command's shortcut: the dialog waits for its new keys.
pub(crate) fn edit(h: &mut Harness<'_, SoundApp>, id: &str) {
    let cell = cell(h, id);
    click(h, &cell);
    assert!(h.query_by_label(&waiting(id)).is_some(), "{cell} waits for keys");
}

fn waiting(id: &str) -> String {
    format!("{}: press keys", keymap::label_of(id))
}

#[test]
fn the_dialog_gives_a_command_the_keys_pressed_after_choosing_it() {
    let mut h = dialog(demo(), "window.shortcuts");
    edit(&mut h, "window.shortcuts");
    press(&mut h, CMD_ALT, Key::K);
    assert!(h.query_by_label(&waiting("window.shortcuts")).is_none(), "one press is the shortcut");
    assert_eq!(h.state().ui.shortcuts.shortcut_of("window.shortcuts").as_deref(), Some("Cmd+Alt+K"), "in force before the dialog is closed");
    assert!(h.query_by_label(&cell(&h, "window.shortcuts")).is_some(), "the row shows the new keys");
    assert!(h.state().ui.show_shortcuts, "the press that was given did not run anything");

    // OK closes the dialog, and the keys now run the command: they open it again.
    click(&mut h, "OK");
    assert!(!h.state().ui.show_shortcuts);
    press(&mut h, CMD_ALT, Key::K);
    assert!(h.state().ui.show_shortcuts);
}

#[test]
fn escape_leaves_the_shortcut_as_it_was() {
    let mut h = dialog(demo(), "window.shortcuts");
    edit(&mut h, "window.shortcuts");
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.query_by_label(&waiting("window.shortcuts")).is_none());
    assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default());
    assert!(h.state().ui.show_shortcuts, "Escape ended the waiting, not the dialog");
}

#[test]
fn keys_another_command_has_are_taken_only_when_the_person_says_so() {
    let save = keymap::default_of("session.save").unwrap();
    let (mods, key) = soundcraft_ui_egui::shortcuts::parse(save).unwrap();
    for (answer, taken) in [("Undo Changes", false), ("Take It", true)] {
        let mut h = dialog(demo(), "window.shortcuts");
        edit(&mut h, "window.shortcuts");
        press(&mut h, mods, key);
        assert!(h.state().dialogs.open.is_none(), "Save did not run");
        assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default(), "nothing changed yet");

        click(&mut h, answer);
        assert_eq!(h.state().ui.shortcuts.shortcut_of("window.shortcuts").is_some(), taken, "{answer}");
        assert_eq!(h.state().ui.shortcuts.shortcut_of("session.save").is_none(), taken, "{answer}");
        assert_eq!(h.state().ui.shortcuts.is_changed("session.save"), taken, "{answer}: Save has none until it is reset");
    }
}

#[test]
fn a_key_that_plays_is_a_key_to_give_while_the_dialog_is_open() {
    let mut h = dialog(demo(), "window.shortcuts");
    press(&mut h, Modifiers::NONE, Key::Space);
    assert!(!h.state().is_playing(), "Space does not play behind the dialog");
    edit(&mut h, "window.shortcuts");
    press(&mut h, Modifiers::NONE, Key::Space);
    assert!(!h.state().is_playing());
    click(&mut h, "Take It");
    assert_eq!(h.state().ui.shortcuts.shortcut_of("window.shortcuts").as_deref(), Some("Space"));
}

#[test]
fn a_command_given_its_default_back_takes_the_keys_from_the_one_that_had_them() {
    let mut app = demo();
    let save = keymap::default_of("session.save").unwrap();
    app.run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": save})).unwrap();
    let mut h = dialog(app, "session.save");
    click(&mut h, &format!("Restore the default for {}", keymap::label_of("session.save")));
    assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default(), "Save has its keys, and the other command none");

    // The command does the same, and says whose keys they were.
    let mut app = demo();
    app.run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": save})).unwrap();
    let r = app.run("ui.shortcut", json!({"command": "session.save", "reset": true})).unwrap();
    assert_eq!((&r["shortcut"], &r["replaced"]), (&json!(save), &json!("window.shortcuts")));
    assert_eq!(app.ui.shortcuts, keymap::Rebinds::default());
}

#[test]
fn cancel_leaves_the_shortcuts_as_they_were_when_the_dialog_opened_and_ok_keeps_the_changes() {
    for (button, kept) in [("Cancel", false), ("OK", true)] {
        let mut app = demo();
        app.run("ui.shortcut", json!({"command": "session.save", "shortcut": "F9"})).unwrap();
        let opened_with = app.ui.shortcuts.clone();
        let mut h = dialog(app, "window.shortcuts");
        edit(&mut h, "window.shortcuts");
        press(&mut h, CMD_ALT, Key::K);
        assert_ne!(h.state().ui.shortcuts, opened_with);
        click(&mut h, button);
        assert!(!h.state().ui.show_shortcuts, "{button} closes the dialog");
        assert_eq!(h.state().ui.shortcuts != opened_with, kept, "{button}");
        assert_eq!(h.state().ui.shortcuts.shortcut_of("session.save").as_deref(), Some("F9"), "what was changed before is kept either way");
    }
}

/// A shortcut changed by a command while the dialog is open is shown there, and Cancel does not undo it.
#[test]
fn a_change_made_by_a_command_while_the_dialog_is_open_is_kept() {
    let mut h = dialog(demo(), "window.shortcuts");
    h.state_mut().run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": "Cmd+Alt+K"})).unwrap();
    h.run_steps(3);
    search(&mut h, "window.shortcuts");
    assert!(h.query_by_label(&cell(&h, "window.shortcuts")).is_some(), "the row shows it");
    click(&mut h, "Cancel");
    assert!(!h.state().ui.show_shortcuts);
    assert_eq!(h.state().ui.shortcuts.shortcut_of("window.shortcuts").as_deref(), Some("Cmd+Alt+K"));
}

/// Cancel undoes what the person did in the dialog and nothing a command did meanwhile, also when the dialog is closed
/// before it was drawn again.
#[test]
fn cancel_undoes_the_edits_made_in_the_dialog_and_no_command() {
    for drawn in [true, false] {
        let mut h = dialog(demo(), "window.shortcuts");
        edit(&mut h, "window.shortcuts");
        press(&mut h, CMD_ALT, Key::K);
        h.state_mut().run("ui.shortcut", json!({"command": "session.save", "shortcut": "F9"})).unwrap();
        if drawn {
            h.run_steps(3);
            click(&mut h, "Cancel");
        } else {
            h.state_mut().run("window.shortcuts", json!({})).unwrap();
            h.run_steps(3);
        }
        assert!(!h.state().ui.show_shortcuts);
        assert_eq!(h.state().ui.shortcuts.shortcut_of("window.shortcuts"), None, "drawn: {drawn}: the person's edit is undone");
        assert_eq!(h.state().ui.shortcuts.shortcut_of("session.save").as_deref(), Some("F9"), "drawn: {drawn}: the command's stays");
    }
}

/// `ui.set` takes the whole state in and out. What Cancel goes back to is not part of what is saved, and stays; shortcuts
/// set that way are a command's change like any other.
#[test]
fn cancel_still_undoes_the_edits_after_the_ui_state_is_set() {
    for (patch, after) in
        [(json!({"narrow_mix": true}), json!({})), (json!({"shortcuts": {"session.save": ["F9"]}}), json!({"session.save": ["F9"]}))]
    {
        let mut h = dialog(demo(), "window.shortcuts");
        edit(&mut h, "window.shortcuts");
        press(&mut h, CMD_ALT, Key::K);
        h.state_mut().run("ui.set", patch.clone()).unwrap();
        h.run_steps(3);
        click(&mut h, "Cancel");
        assert_eq!(serde_json::to_value(&h.state().ui.shortcuts).unwrap(), after, "{patch}");
    }
}

/// `ui.set` refuses the shortcuts `ui.shortcut` refuses, and then changes nothing else either. One of a command this
/// build does not know is kept, as in saved preferences.
#[test]
fn the_ui_state_takes_no_shortcut_that_the_command_refuses() {
    let mut app = demo();
    for bad in [json!({"edit.tool": ["K"]}), json!({"view.zoom_by": ["K"]}), json!({"session.save": ["Cmd+"]})] {
        app.run("ui.set", json!({"shortcuts": bad, "narrow_mix": true})).unwrap_err();
        assert!(app.ui.shortcuts.0.is_empty() && !app.ui.narrow_mix, "{bad}");
    }
    let good = json!({"session.save": ["F9"], "session.close": [], "a.later_command": ["K"]});
    app.run("ui.set", json!({"shortcuts": good})).unwrap();
    assert_eq!(serde_json::to_value(&app.ui.shortcuts).unwrap(), good);
}

/// Nor the same keys for two commands: they would run one of them only. Commands that have them by default both keep them.
#[test]
fn the_ui_state_gives_no_keys_to_two_commands() {
    let mut app = demo();
    for twice in [
        json!({"session.save": ["F9"], "window.shortcuts": ["Cmd+Alt+K", "F9"]}),
        json!({"transport.play": ["Space", "Cmd+Alt+K"], "window.shortcuts": ["Space"]}),
    ] {
        app.run("ui.set", json!({"shortcuts": twice})).unwrap_err();
        assert!(app.ui.shortcuts.0.is_empty(), "{twice}");
    }
    let shared = json!({"transport.play": ["Space", "Cmd+Alt+K"], "transport.stop": ["Space", "F9"], "a.later_command": ["F9"]});
    app.run("ui.set", json!({"shortcuts": shared})).unwrap();
    assert_eq!(serde_json::to_value(&app.ui.shortcuts).unwrap(), shared);
}

/// Shortcuts set by `ui.set` while the dialog is open are what it goes on with: its OK does not take them back.
#[test]
fn ok_keeps_the_shortcuts_the_ui_state_was_set_to_while_the_dialog_was_open() {
    let mut h = dialog(demo(), "window.shortcuts");
    h.state_mut().run("ui.set", json!({"shortcuts": {"session.save": ["F9"]}})).unwrap();
    h.run_steps(3);
    // The dialog has opened again, with no search.
    search(&mut h, "window.shortcuts");
    edit(&mut h, "window.shortcuts");
    press(&mut h, CMD_ALT, Key::K);
    click(&mut h, "OK");
    assert!(!h.state().ui.show_shortcuts);
    assert_eq!(serde_json::to_value(&h.state().ui.shortcuts).unwrap(), json!({"session.save": ["F9"], "window.shortcuts": ["Cmd+Alt+K"]}));
}

/// Some commands only open a dialog from their menu item. Keys given to one open it as well, and a command stays refused.
#[test]
fn a_command_that_only_opens_a_dialog_opens_it_from_the_keys_it_was_given() {
    for id in ["ui.clip_gain_dialog", "ui.new_tracks_dialog", "ui.bounce_dialog"] {
        let mut app = demo();
        let audio = |t: &soundcraft_model::Track| {
            t.playlist().and_then(|p| p.clips.first()).filter(|c| matches!(c.content, soundcraft_model::ClipContent::Audio { .. })).map(|c| c.id)
        };
        let clip = app.engine.session().tracks.iter().find_map(audio).unwrap();
        app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
        if id != "ui.clip_gain_dialog" {
            assert!(app.run(id, json!({})).is_err(), "{id} is the menu's alone");
        }
        app.run("ui.shortcut", json!({"command": id, "shortcut": "Cmd+Alt+K"})).unwrap();
        let mut h = harness(app);
        assert!(h.state().dialogs.open.is_none());
        press(&mut h, CMD_ALT, Key::K);
        assert!(h.state().dialogs.open.is_some(), "{id} opens its dialog");
    }
}

/// Zoom Toggle fits the selection to the tracks on screen, whichever keys run it.
#[test]
fn zoom_toggle_from_other_keys_zooms_as_its_menu_item_does() {
    let zoomed = |by_keys: bool| {
        let mut app = demo();
        app.run("edit.select", json!({"tracks": ["Kick"], "start": 48_000, "end": 96_000})).unwrap();
        app.run("ui.shortcut", json!({"command": "view.zoom_toggle", "shortcut": "Cmd+Alt+K"})).unwrap();
        let mut h = harness(app);
        if by_keys {
            press(&mut h, CMD_ALT, Key::K);
        } else {
            soundcraft_ui_egui::menus::invoke_menu(h.state_mut(), "view.zoom_toggle", "");
            h.run_steps(3);
        }
        assert!(h.state().engine.session().edit.zoom_toggle.is_some());
        format!("{:?}", h.state().engine.session().edit)
    };
    assert_eq!(zoomed(true), zoomed(false));
}

/// Recalling a window configuration arranges the windows. The shortcuts stay as they are, whether it was saved before
/// they could be changed or with others, and an open dialog still goes back to what it opened with.
#[test]
fn recalling_a_window_configuration_keeps_the_shortcuts() {
    let mut other = demo();
    other.run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": "F9"})).unwrap();
    let with_others = serde_json::to_value(&other.ui).unwrap();
    let mut older = serde_json::to_value(&demo().ui).unwrap();
    older.as_object_mut().unwrap().remove("shortcuts");
    for saved in [older, with_others] {
        let mut app = demo();
        app.run("ui.shortcut", json!({"command": "session.save", "shortcut": "F9"})).unwrap();
        let opened_with = app.ui.shortcuts.clone();
        let mut h = dialog(app, "window.shortcuts");
        edit(&mut h, "window.shortcuts");
        press(&mut h, CMD_ALT, Key::K);
        let edited = h.state().ui.shortcuts.clone();
        assert_ne!(edited, opened_with);
        windows::recall_configuration(h.state_mut(), &saved).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().ui.shortcuts, edited);
        click(&mut h, "Cancel");
        assert_eq!(h.state().ui.shortcuts, opened_with);
    }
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

/// Ctrl in a shortcut is the Mac's Control key. Where there is none the chord is refused, not kept as one that never
/// runs; the default a command has with it can still be given back.
#[test]
fn a_mac_control_chord_is_refused_where_it_cannot_be_pressed() {
    for os in SYSTEMS {
        let mut h = harness(demo());
        h.ctx.set_os(os);
        let app = h.state_mut();
        let set = app.run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": "Ctrl+K"}));
        assert_eq!(set.is_ok(), os == OperatingSystem::Mac, "{os:?}: {set:?}");
        assert_eq!(app.ui.shortcuts.is_changed("window.shortcuts"), set.is_ok(), "{os:?}");

        let height = keymap::default_of("track.height_up").unwrap();
        app.run("ui.shortcut", json!({"command": "track.height_up", "shortcut": null})).unwrap();
        app.run("ui.shortcut", json!({"command": "track.height_up", "shortcut": height})).unwrap();
        assert!(!app.ui.shortcuts.is_changed("track.height_up"), "{os:?}");
    }
}

/// `ui.set` goes by the same rules: it refuses that chord there too, and keeps Ctrl with an arrow as the command does, so
/// that it is found to be the one Track Height has.
#[test]
fn the_ui_state_takes_shortcuts_as_this_system_has_them() {
    for os in SYSTEMS {
        let mac = os == OperatingSystem::Mac;
        let mut h = harness(demo());
        h.ctx.set_os(os);
        let app = h.state_mut();
        let set = app.run("ui.set", json!({"shortcuts": {"window.shortcuts": ["Ctrl+K"]}}));
        assert_eq!(set.is_ok(), mac, "{os:?}: {set:?}");
        // The default a command has with it can stay beside other keys.
        app.run("ui.set", json!({"shortcuts": {"window.search": ["Cmd+Ctrl+S", "Cmd+Alt+K"]}})).unwrap();

        app.run("ui.set", json!({"shortcuts": {"window.shortcuts": ["Cmd+Up"]}})).unwrap();
        assert_eq!(app.ui.shortcuts.shortcut_of("track.height_up").is_some(), mac, "{os:?}");
        app.run("ui.shortcut", json!({"command": "track.height_up", "reset": true})).unwrap();
        assert_eq!(app.ui.shortcuts.shortcut_of("window.shortcuts").is_some(), mac, "{os:?}: they are Track Height's again");
    }
}

const SYSTEMS: [OperatingSystem; 3] = [OperatingSystem::Mac, OperatingSystem::Windows, OperatingSystem::Nix];
/// Track Height and Clip Gain. Their shortcuts have the Mac's Control key and off macOS the Ctrl key, which is Cmd in every
/// other shortcut.
const CTRL_ARROWS: [&str; 4] = ["track.height_up", "track.height_down", "clip.gain_nudge_up", "clip.gain_nudge_down"];

/// `ui.shortcut` says whose keys Ctrl with an arrow are off macOS, and that command shows none until it has them back. On a
/// Mac Cmd with an arrow is free.
#[test]
fn the_ctrl_arrows_are_taken_from_the_command_that_has_them_off_macos() {
    for (os, id) in SYSTEMS.into_iter().flat_map(|os| CTRL_ARROWS.map(|id| (os, id))) {
        let mac = os == OperatingSystem::Mac;
        let mut h = harness(demo());
        h.ctx.set_os(os);
        let app = h.state_mut();
        let pressed = keymap::default_of(id).unwrap().replace("Ctrl", "Cmd");
        let r = app.run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": pressed})).unwrap();
        assert_eq!(r["replaced"], if mac { json!(null) } else { json!(id) }, "{os:?}: {id}");
        assert_eq!(app.ui.shortcuts.shortcut_of(id).is_some(), mac, "{os:?}: {id}");
        app.run("ui.shortcut", json!({"command": id, "reset": true})).unwrap();
        assert!(app.ui.shortcuts.shortcut_of(id).is_some(), "{os:?}: {id}");
        assert_eq!(app.ui.shortcuts.shortcut_of("window.shortcuts").is_some(), mac, "{os:?}: {id}");
    }
}

/// Taken in the dialog, they run the new command, and go back to the one that had them when that is reset.
#[test]
fn ctrl_arrows_taken_in_the_dialog_go_back_when_their_command_is_reset() {
    for (os, id) in [OperatingSystem::Windows, OperatingSystem::Nix].into_iter().flat_map(|os| CTRL_ARROWS.map(|id| (os, id))) {
        let (default, key) = soundcraft_ui_egui::shortcuts::parse(keymap::default_of(id).unwrap()).unwrap();
        // Without `ctrl`, which the dialog's field reads as a key of its own in a test that runs on a Mac.
        let mods = Modifiers { command: true, ctrl: false, ..default };
        let mut h = harness(demo());
        h.ctx.set_os(os);
        h.state_mut().ui.show_shortcuts = true;
        h.run_steps(3);
        search(&mut h, "window.shortcuts");
        edit(&mut h, "window.shortcuts");
        press(&mut h, mods, key);
        click(&mut h, "Take It");
        assert_eq!(h.state().ui.shortcuts.shortcut_of(id), None, "{os:?}: {id}");
        click(&mut h, "OK");
        press(&mut h, mods, key);
        assert!(h.state().ui.show_shortcuts, "{os:?}: the keys {id} had open the window they were given to");
        h.state_mut().run("ui.shortcut", json!({"command": id, "reset": true})).unwrap();
        assert!(h.state().ui.shortcuts.shortcut_of(id).is_some(), "{os:?}: {id} has its keys again");
        assert_eq!(h.state().ui.shortcuts.shortcut_of("window.shortcuts"), None, "{os:?}: {id}");
    }
}

/// One press of the platform's own, as it reports it, straight to the shortcuts.
fn host_press(ctx: &egui::Context, app: &mut SoundApp, key: Key, physical: Key, modifiers: Modifiers) {
    let keys = [true, false].map(|pressed| egui::Event::Key { key, physical_key: Some(physical), pressed, repeat: false, modifiers });
    let events = [egui::Event::ModifiersChanged(modifiers)].into_iter().chain(keys).collect();
    ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| soundcraft_ui_egui::shortcuts::handle(app, ui.ctx())).textures_delta.clear();
}

/// Some commands run by a second key too, or by their own as the platform spells it. A command without its shortcut has
/// lost those as well.
#[test]
fn a_cleared_command_does_not_run_by_its_second_keys_either() {
    use OperatingSystem::{Mac, Nix, Windows};
    let pc = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    let mac = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
    let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
    for (os, id, key, physical, mods) in [
        (Mac, "edit.extend_selection_down", Key::Colon, Key::Semicolon, ctrl_shift),
        (Mac, "transport.record", Key::F12, Key::F12, Modifiers::NONE),
        (Windows, "transport.record", Key::F12, Key::F12, Modifiers::NONE),
        (Mac, "transport.record", Key::Space, Key::Space, mac | Modifiers::SHIFT),
        (Mac, "view.zoom_in", Key::T, Key::T, Modifiers::NONE),
        (Windows, "view.zoom_out", Key::R, Key::R, Modifiers::NONE),
        (Mac, "transport.go_to_end", Key::Enter, Key::Enter, Modifiers::ALT),
        (Nix, "transport.go_to_end", Key::Enter, Key::Enter, pc),
        (Mac, "window.search", Key::S, Key::S, mac | ctrl_shift),
        (Windows, "edit.cut", Key::Delete, Key::Delete, Modifiers::SHIFT),
        (Windows, "edit.copy", Key::Insert, Key::Insert, pc),
        (Windows, "edit.paste", Key::Insert, Key::Insert, Modifiers::SHIFT),
    ] {
        let ctx = egui::Context::default();
        ctx.set_os(os);
        let ran = |cleared: bool| {
            let mut app = demo();
            let start = app.engine.session().track_by_name("Kick").unwrap().clips()[0].start;
            app.run("edit.select", json!({"tracks": ["Kick"], "start": start, "end": start + 96_000})).unwrap();
            if id == "edit.paste" {
                app.run("edit.copy", json!({})).unwrap();
            }
            if cleared {
                app.run("ui.shortcut", json!({"command": id, "shortcut": null})).unwrap();
            }
            let seen = |app: &SoundApp| {
                let e = &app.engine;
                let requests = e.transport_requests.len();
                (requests, format!("{:?}", e.session().edit), e.can_undo(), e.clipboard.length, app.ui.show_search)
            };
            let before = seen(&app);
            host_press(&ctx, &mut app, key, physical, mods);
            seen(&app) != before
        };
        assert!(ran(false), "{os:?}: {key:?} runs {id} by default");
        assert!(!ran(true), "{os:?}: {key:?} runs nothing once {id} is cleared");
    }
}

/// Nor does one whose shortcut was given to another command, by `ui.shortcut` or in the saved state alone.
#[test]
fn a_command_that_lost_its_keys_does_not_run_by_its_second_keys_either() {
    let ctx = egui::Context::default();
    ctx.set_os(OperatingSystem::Windows);
    for (id, key, mods) in
        [("transport.record", Key::F12, Modifiers::NONE), ("view.zoom_in", Key::T, Modifiers::NONE), ("edit.cut", Key::Delete, Modifiers::SHIFT)]
    {
        let keys = keymap::default_of(id).unwrap();
        for (command, taken) in [
            ("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": keys})),
            ("ui.set", json!({"shortcuts": {"window.shortcuts": [keys]}})),
        ] {
            let mut app = demo();
            app.run("edit.select", json!({"tracks": ["Kick"], "start": 0, "end": 96_000})).unwrap();
            app.run(command, taken).unwrap();
            assert_eq!(app.ui.shortcuts.shortcut_of(id), None, "{command}: {id} shows none");
            let seen = |app: &SoundApp| {
                let e = &app.engine;
                (e.transport_requests.len(), format!("{:?}", e.session().edit), e.can_undo(), e.clipboard.length)
            };
            let before = seen(&app);
            host_press(&ctx, &mut app, key, key, mods);
            assert_eq!(seen(&app), before, "{command}: {key:?} no longer runs {id}");
        }
    }
}

/// Holding the keys given to a zoom keeps zooming, also when the system reports them by their shifted character.
#[test]
fn holding_shifted_punctuation_given_to_a_zoom_repeats_it() {
    let ctx = egui::Context::default();
    let mut app = demo();
    app.run("ui.shortcut", json!({"command": "view.zoom_in", "shortcut": "Shift+/"})).unwrap();
    let mut last = app.engine.session().edit.zoom.samples_per_px;
    for press in ["first", "repeated"] {
        // Not let go in between: egui tells the second press for a repeat by that.
        let key =
            egui::Event::Key { key: Key::Questionmark, physical_key: Some(Key::Slash), pressed: true, repeat: false, modifiers: Modifiers::SHIFT };
        let events = vec![egui::Event::ModifiersChanged(Modifiers::SHIFT), key];
        ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| soundcraft_ui_egui::shortcuts::handle(&mut app, ui.ctx()))
            .textures_delta
            .clear();
        let now = app.engine.session().edit.zoom.samples_per_px;
        assert!(now < last, "the {press} press zooms in");
        last = now;
    }
}

/// German, Spanish and Italian keyboards type + in the place of ], and Cmd+] is meant there (#1441). The key runs the
/// command that has Cmd+] now, but one that was given Cmd++ itself comes first.
#[test]
fn the_bracket_key_that_types_plus_runs_the_command_that_has_it() {
    // Pressed and held: the loops it turned on or off, and whether it zoomed.
    let hold = |command: &str, shortcut: &str| {
        let ctx = egui::Context::default();
        let mut app = demo();
        app.run("ui.shortcut", json!({"command": command, "shortcut": shortcut})).unwrap();
        let state = |app: &SoundApp| (app.engine.session().edit.loop_playback, app.engine.session().edit.zoom.samples_per_px);
        let before = state(&app);
        for _ in ["first", "repeated"] {
            let modifiers = Modifiers::COMMAND;
            let key = egui::Event::Key { key: Key::Plus, physical_key: Some(Key::CloseBracket), pressed: true, repeat: false, modifiers };
            let events = vec![egui::Event::ModifiersChanged(modifiers), key];
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| soundcraft_ui_egui::shortcuts::handle(&mut app, ui.ctx()))
                .textures_delta
                .clear();
        }
        let after = state(&app);
        (before.0 != after.0, before.1 / after.1)
    };
    assert_eq!(hold("options.loop_playback", "Cmd+Alt+J"), (false, 4.0), "Zoom In has the key and repeats");
    assert_eq!(hold("options.loop_playback", "Cmd+]"), (true, 1.0), "given to another command");
    assert_eq!(hold("options.loop_playback", "Cmd+Plus"), (true, 1.0), "Cmd++ itself given to another command");
    assert_eq!(hold("view.zoom_in", "Cmd+Alt+J"), (false, 1.0), "let go by Zoom In");
}

/// Delete is more than Clear's second key: over the piano roll it deletes the notes. It stays when Clear gets other keys.
#[test]
fn delete_still_clears_when_clear_has_other_keys() {
    let mut app = demo();
    app.run("ui.shortcut", json!({"command": "edit.clear", "shortcut": "Cmd+Alt+K"})).unwrap();
    let start = app.engine.session().track_by_name("Kick").unwrap().clips()[0].start;
    app.run("edit.select", json!({"tracks": ["Kick"], "start": start, "end": start + 96_000})).unwrap();
    assert!(!app.engine.can_undo());
    let mut h = harness(app);
    press(&mut h, Modifiers::NONE, Key::Delete);
    assert!(h.state().engine.can_undo(), "Delete cleared the selection");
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

/// Nor can one that needs a value and has no menu item or dialog to get it from: its keys would only give an error.
#[test]
fn a_command_that_needs_a_value_is_refused() {
    let mut app = demo();
    // Also those whose registry text writes a required parameter as a bare name, or as a choice of two.
    for id in ["view.zoom_by", "mix.send_level", "window.plugin", "track.rename", "session.comments", "event.tempo", "markers.delete"] {
        let refused = app.run("ui.shortcut", json!({"command": id, "shortcut": "Cmd+Alt+K"})).unwrap_err();
        assert!(refused.contains("needs a value"), "{id}: {refused}");
    }
    assert_eq!(app.ui.shortcuts, keymap::Rebinds::default());
    // A value that is optional, that a dialog asks for, or that the command's menu item does not give it either.
    for id in ["markers.next", "edit.shuffle_lock", "file.bounce_stems", "ui.new_tracks_dialog", "event.move_song_start"] {
        app.run("ui.shortcut", json!({"command": id, "shortcut": "Cmd+Alt+K"})).unwrap();
    }
}

/// Some commands have several keys by default, one for each choice. One of those can be given to another command, which
/// is said, and comes back when that command lets it go or the one that had it is reset.
#[test]
fn a_key_of_a_command_with_several_is_taken_from_it_and_comes_back() {
    for (id, key, left) in [
        ("edit.tool", "F8", "F5, F6, F7, F9, Cmd+6, Cmd+7"),
        ("edit.mode", "`", "F1, F2, F3, F4, Alt+1, Alt+2, Alt+3, Alt+4"),
        ("clip.rating", "Cmd+Alt+0", "Cmd+Alt+1, Cmd+Alt+2, Cmd+Alt+3, Cmd+Alt+4, Cmd+Alt+5"),
    ] {
        let mut app = demo();
        let mut run = |p: serde_json::Value| app.run("ui.shortcut", p).unwrap();
        let default = run(json!({"command": id}))["shortcut"].clone();
        for back in [json!({"command": "window.shortcuts", "shortcut": null}), json!({"command": id, "reset": true})] {
            let taken = run(json!({"command": "window.shortcuts", "shortcut": key}));
            assert_eq!(taken["replaced"], id, "{key}");
            assert_eq!(run(json!({"command": id}))["shortcut"], left, "{id} without {key}");
            let replaced = run(back.clone())["replaced"].clone();
            assert_eq!(replaced, if back["reset"] == true { json!("window.shortcuts") } else { json!(null) }, "{back}");
            assert_eq!(run(json!({"command": id}))["shortcut"], default, "{id} after {back}");
            assert_eq!(run(json!({"command": "window.shortcuts"}))["shortcut"], json!(null), "after {back}");
        }
    }
}

/// The dialog asks before it takes such a key as well, each time.
#[test]
fn the_dialog_asks_before_it_takes_a_key_from_a_command_with_several() {
    let mut h = dialog(demo(), "window.shortcuts");
    for time in ["first", "second"] {
        edit(&mut h, "window.shortcuts");
        press(&mut h, Modifiers::NONE, Key::F8);
        assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default(), "the {time} time: nothing changed yet");
        click(&mut h, "Take It");
        assert_eq!(serde_json::to_value(&h.state().ui.shortcuts).unwrap(), json!({"window.shortcuts": ["F8"]}), "the {time} time");
        if time == "first" {
            click(&mut h, &format!("Restore the default for {}", keymap::label_of("window.shortcuts")));
        }
    }
    // Opened again with the change, the dialog finds the key where it is now.
    click(&mut h, "OK");
    press(&mut h, Modifiers::NONE, Key::F8);
    assert!(h.state().ui.show_shortcuts, "F8 opens the window it was given to");
    search(&mut h, "session.save");
    edit(&mut h, "session.save");
    press(&mut h, Modifiers::NONE, Key::F8);
    click(&mut h, "Take It");
    assert_eq!(serde_json::to_value(&h.state().ui.shortcuts).unwrap(), json!({"session.save": ["F8"]}));
}

/// The dialog lists that command among those that keep their keys, with the ones it has at the time.
#[test]
fn the_row_of_a_command_with_several_keys_follows_the_one_taken_from_it() {
    let mut h = dialog(demo(), "window.shortcuts");
    let all = cell(&h, "edit.tool");
    edit(&mut h, "window.shortcuts");
    press(&mut h, Modifiers::NONE, Key::F8);
    click(&mut h, "Take It");
    set_field(&mut h, "area", "fixed");
    search(&mut h, &keymap::label_of("edit.tool"));
    let left = cell(&h, "edit.tool");
    assert_ne!(left, all);
    assert!(h.query_by_label(&left).is_some() && h.query_by_label(&all).is_none(), "the row is \"{left}\"");
    // The footer's Undo; the message that says F8 was taken has its own.
    h.get_all_by_role_and_label(Role::Button, "Undo").last().unwrap().click();
    h.run_steps(4);
    assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default());
    assert!(h.query_by_label(&all).is_some() && h.query_by_label(&left).is_none(), "it has F8 again");
    // With the row in sight, Redo takes F8 from it once more.
    h.get_all_by_role_and_label(Role::Button, "Redo").last().unwrap().click();
    h.run_steps(4);
    assert!(h.query_by_label(&left).is_some() && h.query_by_label(&all).is_none(), "the row is \"{left}\" at once");
}

/// A key taken from a command that keeps its keys leaves the dialog as it is: its search, and each step of its undo.
#[test]
fn taking_a_fixed_key_keeps_the_search_and_the_undo_of_the_dialog() {
    let mut h = dialog(demo(), "window.shortcuts");
    let ranks = |h: &Harness<'_, SoundApp>| h.state().ui.shortcuts.shortcut_of("window.shortcuts");
    let searching =
        |h: &Harness<'_, SoundApp>| h.query_by_label(&cell(h, "window.shortcuts")).is_some() && h.query_by_label(&cell(h, "session.save")).is_none();
    let undo = |h: &mut Harness<'_, SoundApp>| {
        h.query_all_by_label("Undo").last().expect("the dialog's Undo").click();
        h.run_steps(4);
    };
    edit(&mut h, "window.shortcuts");
    press(&mut h, CMD_ALT, Key::K);
    edit(&mut h, "window.shortcuts");
    press(&mut h, Modifiers::NONE, Key::F8);
    click(&mut h, "Take It");
    assert_eq!(ranks(&h).as_deref(), Some("F8"));
    assert!(searching(&h), "the search is still there");
    assert!(!h.state().ui.shortcuts.shortcut_of("edit.tool").is_some_and(|keys| keys.contains("F8")), "F8 left Edit Tool");

    undo(&mut h);
    assert_eq!(ranks(&h).as_deref(), Some("Cmd+Alt+K"), "the take goes back");
    assert!(h.state().ui.shortcuts.shortcut_of("edit.tool").is_some_and(|keys| keys.contains("F8")), "and Edit Tool has F8 again");
    assert!(searching(&h));
    undo(&mut h);
    assert_eq!(ranks(&h), None, "so does the first change");
    assert!(searching(&h));
}

/// Play, Stop and Play/Stop have Space by default. One of them given other keys, as well as Space or instead of it,
/// leaves Space playing and stopping for the others.
#[test]
fn space_plays_and_stops_while_a_command_that_has_it_is_left() {
    for id in ["transport.play", "transport.stop", "transport.toggle"] {
        for keys in [["Space", "Cmd+Alt+K"].as_slice(), &["Cmd+Alt+K"]] {
            let mut app = demo();
            app.ui.shortcuts.0.insert(id.to_owned(), keys.iter().map(|&k| k.to_owned()).collect());
            let mut h = harness(app);
            press(&mut h, Modifiers::NONE, Key::Space);
            assert!(h.state().is_playing(), "{id} on {keys:?}: Space plays");
            press(&mut h, Modifiers::NONE, Key::Space);
            assert!(!h.state().is_playing(), "{id} on {keys:?}: Space stops");
            for other in ["transport.play", "transport.stop", "transport.toggle"].into_iter().filter(|other| *other != id) {
                assert_eq!(h.state().ui.shortcuts.shortcut_of(other).as_deref(), Some("Space"), "{id} on {keys:?}: {other} keeps Space");
            }
        }
    }
}

#[test]
fn tooltips_name_the_keys_a_command_has_now() {
    let has = |h: &Harness<'_, SoundApp>, name: &str| h.query_by_label(name).is_some();
    let mut h = harness(demo());
    h.ctx.set_os(OperatingSystem::Mac);
    h.run_steps(3);
    for name in ["New Tracks… (Cmd+Shift+N)", "New Group… (Cmd+G)", "Zoom in (Cmd+])", "Zoom Toggle (E)", "Go to End (End)", "Return to Zero (Home)"]
    {
        assert!(has(&h, name), "{name}");
    }

    // Given other keys, New Tracks takes them from New Group, which is left without any.
    for (command, shortcut) in [
        ("track.new", json!("Cmd+G")),
        ("view.zoom_in", json!("Cmd+Alt+K")),
        ("view.zoom_toggle", json!("Cmd+Alt+J")),
        ("transport.go_to_end", json!(null)),
        ("transport.rtz", json!("Shift+Home")),
    ] {
        h.state_mut().run("ui.shortcut", json!({"command": command, "shortcut": shortcut})).unwrap();
    }
    h.run_steps(3);
    for name in ["New Tracks… (Cmd+G)", "New Group…", "Zoom in (Cmd+Alt+K)", "Zoom Toggle (Cmd+Alt+J)", "Go to End", "Return to Zero (Shift+Home)"]
    {
        assert!(has(&h, name), "{name}");
    }
    h.ctx.set_os(OperatingSystem::Windows);
    h.run_steps(3);
    assert!(has(&h, "New Tracks… (Ctrl+G)"), "with the keys as this system calls them");
}

#[test]
fn the_tooltip_of_a_tool_does_not_name_a_key_that_was_given_away() {
    let mut h = harness(demo());
    h.ctx.set_os(OperatingSystem::Mac);
    h.run_steps(3);
    let has = |h: &Harness<'_, SoundApp>, name: &str| h.query_by_label(name).is_some();
    assert!(has(&h, "Grabber (F8)") && has(&h, "Waveform zoom in (Cmd+Alt+])"));
    for (command, key) in [("window.shortcuts", "F8"), ("window.about", "Cmd+Alt+]")] {
        h.state_mut().run("ui.shortcut", json!({"command": command, "shortcut": key})).unwrap();
    }
    h.run_steps(3);
    for name in ["Grabber", "Selector (F7)", "Waveform zoom in"] {
        assert!(has(&h, name), "{name}");
    }
    // Smart Tool's name never has keys: its tooltip is its description.
    let smart = h.get_by_role_and_label(Role::Button, "Smart Tool").accesskit_node().description();
    assert_eq!(smart.as_deref(), Some("Smart Tool"));
}

/// F12 records at once as well as Cmd+Space, and the Record button (which arms Record Ready) names it with it until
/// it is given to another command.
#[test]
fn the_tooltip_of_record_names_f12_only_while_it_records() {
    for (given, shown) in [(false, "Record Ready (record at once: F12 or Cmd+Space)"), (true, "Record Ready (record at once: Cmd+Space)")] {
        let mut app = demo();
        if given {
            app.run("ui.shortcut", json!({"command": "edit.undo", "shortcut": "F12"})).unwrap();
        }
        let mut h = harness(app);
        h.ctx.set_os(OperatingSystem::Mac);
        h.run_steps(3);
        // Record is the button after Play, of the same size.
        let play = h.get_by_role_and_label(Role::Button, "Play").rect();
        h.hover_at(play.center() + vec2(play.width() + 3.0, 0.0));
        h.run_steps(60);
        assert!(h.query_all_by_label(shown).next().is_some(), "{shown}");
    }
}

/// Cmd+C copies selected text of the window as well as clips. Given to another command, the keys that copy run that
/// command only.
#[test]
fn keys_that_copy_given_to_another_command_do_not_copy_selected_text() {
    let mac = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
    let pc = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    for (os, keys, key, mods) in [
        (OperatingSystem::Mac, "Cmd+C", Key::C, mac),
        (OperatingSystem::Windows, "Cmd+C", Key::C, pc),
        (OperatingSystem::Windows, "Cmd+Insert", Key::Insert, pc),
    ] {
        for (given_to, copies) in [(None, true), (Some("edit.copy"), true), (Some("window.shortcuts"), false)] {
            let ctx = egui::Context::default();
            ctx.set_os(os);
            let mut app = demo();
            if let Some(id) = given_to {
                app.run("ui.shortcut", json!({"command": id, "shortcut": keys})).unwrap();
            }
            keymap::sync(&app.ui.shortcuts);
            // One pass over a label; whether it sent text to the clipboard.
            let copied = |events: Vec<egui::Event>| {
                let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                    soundcraft_ui_egui::shortcuts::clipboard_keys(ui.ctx(), &[]);
                    ui.label("selected label text");
                });
                out.textures_delta.clear();
                out.platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(_)))
            };
            let button = |x: f32, pressed: bool| egui::Event::PointerButton {
                pos: egui::pos2(x, 6.0),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            let moved = |x: f32| egui::Event::PointerMoved(egui::pos2(x, 6.0));
            for events in [vec![], vec![moved(1.0), button(1.0, true)], vec![moved(400.0)], vec![button(400.0, false)]] {
                copied(events);
            }
            let press = egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: mods };
            assert_eq!(copied(vec![press]), copies, "{os:?}: {keys} given to {given_to:?}");
        }
    }
}

/// The answer to a request an agent sends by the channel `tx`, once the passes it takes have run.
pub(crate) fn agent_sends(
    h: &mut Harness<'_, SoundApp>,
    tx: &std::sync::mpsc::Sender<ControlRequest>,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    let (reply, answered) = std::sync::mpsc::channel();
    let scope = std::sync::Arc::new(AgentScope { roots: AutomationRoots::none(), folders: json!({}) });
    tx.send(ControlRequest::for_agent(method.into(), params, reply, scope)).unwrap();
    for _ in 0..20 {
        // (queued input comes in here in the desktop app) Then `before_input`, as the host does: it ends the agent's
        // folders at the start of the next frame, so the person's keys after the agent's are the person's again.
        let (ctx, mut raw) = (h.ctx.clone(), std::mem::take(h.input_mut()));
        h.state_mut().raw_input_hook(&ctx, &mut raw);
        h.state_mut().before_input(&ctx, &raw);
        *h.input_mut() = raw;
        h.step();
    }
    answered.try_recv().expect("the request was answered")
}

/// A key an agent sends goes to the open dialog like one the person presses. It gives no shortcut there: the person's
/// next press of it would run a command with their own rights.
#[test]
fn a_key_an_agent_sends_to_the_dialog_changes_no_shortcut() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut h = dialog(demo().with_control(rx), "window.shortcuts");
    edit(&mut h, "window.shortcuts");
    let sent = agent_sends(&mut h, &tx, "ui.key", json!({"key": "k", "cmd": true, "alt": true}));
    assert_eq!(sent["ok"], true);
    assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default(), "the agent's key gave no shortcut");
    assert!(h.state().ui.status.contains("Only you can change them"), "{}", h.state().ui.status);

    // The dialog shows the shortcut in force, and the person's own press changes it.
    search(&mut h, "window.shortcuts");
    assert!(h.query_by_label(&cell(&h, "window.shortcuts")).is_some());
    edit(&mut h, "window.shortcuts");
    press(&mut h, CMD_ALT, Key::K);
    assert_eq!(h.state().ui.shortcuts.shortcut_of("window.shortcuts").as_deref(), Some("Cmd+Alt+K"));
}

/// Once the person changed something in the dialog, the answer to it is theirs. An agent's Cancel would undo the change,
/// and after its OK the person's own Cancel could not.
#[test]
fn an_agent_does_not_answer_the_dialog_for_the_person() {
    let by_agent = |way: &str, edited: bool| {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut h = dialog(demo().with_control(rx), "window.shortcuts");
        if edited {
            edit(&mut h, "window.shortcuts");
            press(&mut h, CMD_ALT, Key::K);
        }
        let changed = h.state().ui.shortcuts.clone();
        let answer = match way {
            "Escape" => agent_sends(&mut h, &tx, "ui.key", json!({"key": "escape"})),
            "Cancel" | "OK" => {
                let at = h.get_by_role_and_label(Role::Button, way).rect().center();
                agent_sends(&mut h, &tx, "ui.click", json!({"x": at.x, "y": at.y}))
            }
            method => agent_sends(&mut h, &tx, method, json!({"id": "window.shortcuts"})),
        };
        assert_eq!(h.state().ui.shortcuts, changed, "{way}: {answer}");
        h
    };
    for way in ["Escape", "Cancel", "OK", "engine.execute", "ui.menu.invoke"] {
        let mut h = by_agent(way, true);
        assert!(h.state().ui.show_shortcuts, "{way}: the dialog stays");
        if matches!(way, "Escape" | "Cancel" | "OK") {
            assert!(h.state().ui.status.contains("tried to close Keyboard Shortcuts"), "{way}: {}", h.state().ui.status);
        }
        click(&mut h, "Cancel");
        assert!(!h.state().ui.show_shortcuts);
        assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default(), "{way}: the person's Cancel undoes their change");
    }
    for way in ["Cancel", "OK", "engine.execute"] {
        assert!(!by_agent(way, false).state().ui.show_shortcuts, "{way}: with nothing changed the dialog closes");
    }
}

/// A control outside the dialogs that has the focus leaves the chords to the session (#2975): also the ones the person
/// gave, and not the ones a command had before.
#[test]
fn keys_given_to_a_command_work_from_a_focused_control() {
    let mut app = demo();
    app.run("ui.shortcut", json!({"command": "edit.undo", "shortcut": "Cmd+Alt+Shift+U"})).unwrap();
    let mut h = harness(app);
    let volume = |h: &Harness<'_, SoundApp>| h.state().engine.session().track_by_name("Kick").unwrap().mixer.volume_db;
    let before = volume(&h);
    h.state_mut().run("mix.volume", json!({"track": "Kick", "db": before - 7.0})).unwrap();
    h.get_by_role_and_label(Role::Button, "Solo for Kick").focus();
    h.run_steps(2);
    press(&mut h, Modifiers::COMMAND, Key::Z);
    assert_eq!(volume(&h), before - 7.0, "Cmd+Z was let go");
    press(&mut h, CMD_ALT | Modifiers::SHIFT, Key::U);
    assert_eq!(volume(&h), before, "undone by the new keys");
    assert!(h.get_by_role_and_label(Role::Button, "Solo for Kick").is_focused(), "the focus stays");
}

/// New Tracks waits for the take being recorded (#2435), also by keys given to the menu item that opens its dialog.
#[test]
fn a_dialog_that_waits_for_the_take_does_not_open_from_the_keys_it_was_given() {
    let mut app = demo();
    app.run("ui.shortcut", json!({"command": "ui.new_tracks_dialog", "shortcut": "Cmd+Alt+K"})).unwrap();
    app.engine.transport.recording = true;
    let mut h = harness(app);
    press(&mut h, CMD_ALT, Key::K);
    assert!(h.state().dialogs.open.is_none(), "no dialog opens over the take");
    assert!(h.state().engine.transport.recording);
    assert!(h.state().ui.status.contains("record"), "the status line says why: {}", h.state().ui.status);
}

/// Cut and Clear from the keys they were given keep to the MIDI editor under the pointer, as from their own.
#[test]
fn given_keys_of_cut_and_clear_keep_to_the_midi_editor_under_the_pointer() {
    for command in ["edit.cut", "edit.clear"] {
        let mut app = demo();
        app.run("ui.shortcut", json!({"command": command, "shortcut": "Cmd+Alt+K"})).unwrap();
        let clip = app.engine.session().track_by_name("Kick").unwrap().clips()[0].id;
        app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
        app.run("window.event_list", json!({})).unwrap();
        let mut h = harness(app);
        let over = h.get_by_label("Select a MIDI clip.").rect().center();
        h.event(egui::Event::PointerMoved(over));
        h.run_steps(2);
        press(&mut h, CMD_ALT, Key::K);
        assert!(h.state().engine.session().find_clip(clip).is_some(), "{command}: no MIDI clip is open, so nothing goes");
    }
}
