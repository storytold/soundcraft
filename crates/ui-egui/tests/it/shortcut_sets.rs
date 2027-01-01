//! Named sets of shortcuts (#72): kept, picked and shared as files, in the Keyboard Shortcuts dialog and by
//! `ui.shortcut_set`. A set follows the rules of a changed shortcut (`rebind_shortcuts`).

use crate::rebind_shortcuts::{CMD_ALT, agent_sends, click, demo, dialog, edit, harness, press};
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use serde_json::{Value, json};
use soundcraft_ui_egui::{Services, SoundApp, keymap, windows};
use std::path::{Path, PathBuf};

fn set(app: &mut SoundApp, params: Value) -> Value {
    app.run("ui.shortcut_set", params.clone()).unwrap_or_else(|e| panic!("{params}: {e}"))
}

fn give(app: &mut SoundApp, id: &str, keys: &str) {
    app.run("ui.shortcut", json!({"command": id, "shortcut": keys})).unwrap();
}

fn shortcut(app: &SoundApp, id: &str) -> Option<String> {
    app.ui.shortcuts.shortcut_of(id)
}

/// The demo with the set Film, where Save has F9, and SoundCraft's own shortcuts in force.
fn with_film() -> SoundApp {
    let mut app = demo();
    give(&mut app, "session.save", "F9");
    set(&mut app, json!({"set": "Film", "store": true}));
    set(&mut app, json!({"set": "SoundCraft"}));
    app
}

/// Clicks the last control of that name: the question under the list comes after the set row, which can have the same words.
fn answer(h: &mut Harness<'_, SoundApp>, label: &str) {
    h.query_all_by_label(label).last().unwrap_or_else(|| panic!("no {label}")).click();
    h.run_steps(4);
}

/// Picks a set in the dialog.
fn pick(h: &mut Harness<'_, SoundApp>, name: &str) {
    h.get_by_role_and_label(Role::ComboBox, "Set:").click();
    h.run_steps(4);
    h.get_by_role_and_label(Role::ListBoxOption, name).click();
    h.run_steps(4);
}

fn says(h: &Harness<'_, SoundApp>, part: &str) -> bool {
    h.query_all_by_label_contains(part).next().is_some()
}

/// A folder of the test's own, gone after it.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("soundcraft-shortcut-sets-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// File dialogs that answer with `file`.
fn picking(file: &Path) -> Services {
    let (open, save) = (file.to_owned(), file.to_owned());
    Services {
        pick_open: Some(Box::new(move |purpose, kinds| {
            assert_eq!((purpose, kinds), ("window.shortcuts", &["json"][..]));
            Some(open.clone())
        })),
        pick_save: Some(Box::new(move |purpose, suggested| {
            assert_eq!((purpose, suggested), ("window.shortcuts", Path::new("Film.json")));
            Some(save.clone())
        })),
        ..Services::default()
    }
}

#[test]
fn a_set_keeps_the_shortcuts_and_is_put_in_force_again() {
    let mut app = demo();
    let own = keymap::default_of("session.save").map(str::to_owned);
    assert_eq!(set(&mut app, json!({})), json!({"set": "SoundCraft", "modified": false, "sets": ["SoundCraft"]}));
    give(&mut app, "session.save", "F9");
    assert_eq!(set(&mut app, json!({}))["modified"], true);
    let stored = set(&mut app, json!({"set": "Film", "store": true}));
    assert_eq!(stored, json!({"set": "Film", "modified": false, "sets": ["SoundCraft", "Film"]}));

    // What is changed after that is not in the set until it is stored.
    give(&mut app, "session.save", "Cmd+Alt+K");
    assert_eq!(set(&mut app, json!({}))["modified"], true);
    assert_eq!(set(&mut app, json!({"set": "SoundCraft"}))["modified"], false);
    assert_eq!(shortcut(&app, "session.save"), own);
    set(&mut app, json!({"set": "Film"}));
    assert_eq!(shortcut(&app, "session.save").as_deref(), Some("F9"));

    // Without `set` it is the one in use.
    give(&mut app, "session.save", "Cmd+Alt+K");
    set(&mut app, json!({"store": true}));
    assert_eq!(set(&mut app, json!({"rename": "Sound"})), json!({"set": "Sound", "modified": false, "sets": ["SoundCraft", "Sound"]}));
    assert_eq!(shortcut(&app, "session.save").as_deref(), Some("Cmd+Alt+K"));
    assert_eq!(set(&mut app, json!({"delete": true})), json!({"set": "SoundCraft", "modified": false, "sets": ["SoundCraft"]}));
    assert_eq!(shortcut(&app, "session.save"), own);
}

#[test]
fn a_call_that_cannot_be_done_changes_nothing() {
    let mut app = with_film();
    let before = (app.ui.shortcuts.clone(), app.ui.shortcut_sets.clone());
    for bad in [
        json!({"set": "None"}),
        json!({"set": 7}),
        json!({"set": "Film", "store": "yes"}),
        json!({"set": "Film", "store": true, "delete": true}),
        json!({"store": true}),
        json!({"set": "soundcraft", "store": true}),
        json!({"set": "  ", "store": true}),
        json!({"rename": "Mine"}),
        json!({"delete": true}),
        json!({"set": "Film", "rename": "SoundCraft"}),
        json!({"set": "Film", "import": "/none/such.json"}),
        json!({"import": "/none/such.json"}),
        json!({"set": "None", "export": "/none/such.json"}),
    ] {
        assert!(app.run("ui.shortcut_set", bad.clone()).is_err(), "{bad} accepted");
        assert_eq!((app.ui.shortcuts.clone(), app.ui.shortcut_sets.clone()), before, "{bad}");
    }
}

/// Saved preferences can have a set under a name the dialog would not take. It cannot be used, and nothing changes.
#[test]
fn a_saved_set_with_a_name_that_is_not_taken_changes_nothing_when_picked() {
    let mut app = with_film();
    app.ui.shortcut_sets = serde_json::from_value(json!({"active": "", "sets": {" odd ": {"session.save": ["F7"]}}})).unwrap();
    let before = (app.ui.shortcuts.clone(), app.ui.shortcut_sets.clone());
    assert!(app.run("ui.shortcut_set", json!({"set": " odd "})).is_err());
    assert_eq!((app.ui.shortcuts.clone(), app.ui.shortcut_sets.clone()), before);
}

/// The sets are saved with the preferences, and `ui.set` takes them by the rules of `ui.shortcut`.
#[test]
fn the_sets_are_part_of_the_saved_ui_state() {
    let app = with_film();
    let saved = serde_json::to_value(&app.ui).unwrap();
    assert_eq!(saved["shortcut_sets"], json!({"active": "", "sets": {"Film": {"session.save": ["F9"]}}}));

    let mut fresh = demo();
    fresh.run("ui.set", json!({"shortcut_sets": saved["shortcut_sets"]})).unwrap();
    assert_eq!(fresh.ui.shortcut_sets, app.ui.shortcut_sets);
    let kept = fresh.ui.shortcut_sets.clone();
    for bad in [
        json!({"sets": {"Tools": {"edit.tool": ["K"]}}}),
        json!({"sets": {"Twice": {"session.save": ["F9"], "window.shortcuts": ["F9"]}}}),
        json!({"sets": {"No keys": {"session.save": ["Cmd+"]}}}),
        json!({"sets": {"SoundCraft": {}}}),
        json!({"sets": {" Film": {}}}),
        json!({"active": "None", "sets": {}}),
    ] {
        assert!(fresh.run("ui.set", json!({"shortcut_sets": bad, "narrow_mix": true})).is_err(), "{bad} accepted");
        assert!(fresh.ui.shortcut_sets == kept && !fresh.ui.narrow_mix, "{bad}");
    }
    let later = json!({"active": "Film", "sets": {"Film": {"a.later_command": ["K"], "session.save": ["F9"]}}});
    fresh.run("ui.set", json!({"shortcut_sets": later})).unwrap();
    assert_eq!(serde_json::to_value(&fresh.ui.shortcut_sets).unwrap(), later, "a command this build does not know is kept");
}

/// Naming the set in use picks it, as `ui.shortcut_set` does: every set stays, and its shortcuts are in force.
#[test]
fn ui_set_picks_a_set_and_keeps_every_other() {
    let film = keymap::Sets { active: "Film".into(), ..with_film().ui.shortcut_sets };
    for own in ["SoundCraft", ""] {
        let mut app = with_film();
        set(&mut app, json!({"set": "Film"}));
        app.run("ui.set", json!({"shortcut_sets": {"active": own}})).unwrap();
        assert_eq!(set(&mut app, json!({})), json!({"set": "SoundCraft", "modified": false, "sets": ["SoundCraft", "Film"]}), "{own:?}");
        assert_eq!(app.ui.shortcuts, keymap::Rebinds::default(), "{own:?}");

        app.run("ui.set", json!({"shortcut_sets": {"active": "Film"}})).unwrap();
        assert_eq!((shortcut(&app, "session.save").as_deref(), &app.ui.shortcut_sets), (Some("F9"), &film));
        app.run("ui.set", json!({"shortcut_sets": {}})).unwrap();
        assert!(app.run("ui.set", json!({"shortcut_sets": {"active": "None"}, "narrow_mix": true})).is_err());
        assert_eq!((shortcut(&app, "session.save").as_deref(), &app.ui.shortcut_sets), (Some("F9"), &film));
        assert!(!app.ui.narrow_mix);
    }
}

/// `sets` takes the place of them all. The set in use after that is in force, unless the call gives the shortcuts too.
#[test]
fn ui_set_replaces_the_sets_and_puts_the_one_in_use_in_force() {
    let mut app = with_film();
    let music = json!({"active": "Music", "sets": {"Music": {"session.save": ["F7"]}}});
    app.run("ui.set", json!({"shortcut_sets": music})).unwrap();
    assert_eq!(set(&mut app, json!({})), json!({"set": "Music", "modified": false, "sets": ["SoundCraft", "Music"]}));
    assert_eq!(shortcut(&app, "session.save").as_deref(), Some("F7"));
    app.run("ui.set", json!({"shortcut_sets": {"sets": {}}})).unwrap();
    assert_eq!((&app.ui.shortcuts, &app.ui.shortcut_sets), (&keymap::Rebinds::default(), &keymap::Sets::default()));

    // As the whole UI state is given back.
    app.run("ui.set", json!({"shortcut_sets": music, "shortcuts": {"session.save": ["F8"]}})).unwrap();
    assert_eq!(set(&mut app, json!({}))["modified"], true);
    assert_eq!(shortcut(&app, "session.save").as_deref(), Some("F8"));
}

/// A pick by `ui.set` stays after Cancel, and one that Cancel could not keep is refused with all that came with it.
#[test]
fn a_set_that_ui_set_picks_is_a_commands_change() {
    let mut h = dialog(with_film(), "window.shortcuts");
    h.state_mut().run("ui.set", json!({"shortcut_sets": {"active": "Film"}})).unwrap();
    h.run_steps(3);
    click(&mut h, "Rename…");
    h.get_by_role_and_label(Role::TextInput, "Name:").click();
    h.run_steps(2);
    press(&mut h, Modifiers::COMMAND, Key::A);
    h.event(Event::Text("Sound".into()));
    h.run_steps(2);
    click(&mut h, "Rename");
    let refused = h.state_mut().run("ui.set", json!({"shortcut_sets": {"active": "Sound"}, "narrow_mix": true})).unwrap_err().to_string();
    assert!(refused.contains("press OK or Cancel there") && !h.state().ui.narrow_mix, "{refused}");
    click(&mut h, "Cancel");
    assert_eq!(h.state().ui.shortcut_sets.active_name(), "Film");
    assert_eq!(shortcut(h.state(), "session.save").as_deref(), Some("F9"));
}

/// The set that `ui.set` puts in use stays in force after Cancel, also when it is the one the dialog opened with.
#[test]
fn a_set_that_ui_set_replaces_and_puts_in_use_stays_in_force_after_cancel() {
    let mut app = with_film();
    set(&mut app, json!({"set": "Film"}));
    let mut h = dialog(app, "window.shortcuts");
    pick(&mut h, "SoundCraft");
    h.state_mut().run("ui.set", json!({"shortcut_sets": {"active": "Film", "sets": {"Film": {"session.save": ["F7"]}}}})).unwrap();
    h.run_steps(3);
    assert_eq!(shortcut(h.state(), "session.save").as_deref(), Some("F7"));
    click(&mut h, "Cancel");
    assert_eq!(shortcut(h.state(), "session.save").as_deref(), Some("F7"));
    assert_eq!(set(h.state_mut(), json!({})), json!({"set": "Film", "modified": false, "sets": ["SoundCraft", "Film"]}));
}

/// Keys with a Mac's Control are none on Windows, so these sets look the same there. Whichever is picked in the dialog is
/// in force with them, before the answer and after OK.
#[test]
fn a_set_picked_in_the_dialog_is_in_force_with_the_keys_of_another_system() {
    let own = |key: &str| json!({"session.save": ["F9"], "session.save_as": [key]});
    let sets = json!({"Alpha": own("Ctrl+F8"), "Beta": own("Ctrl+F7")});
    let mut app = demo();
    app.ui = serde_json::from_value(json!({"shortcuts": sets["Alpha"], "shortcut_sets": {"active": "Alpha", "sets": sets}})).unwrap();
    let mut h = harness(app);
    h.ctx.set_os(egui::os::OperatingSystem::Windows);
    h.state_mut().ui.show_shortcuts = true;
    h.run_steps(3);
    let in_force = |h: &Harness<'_, SoundApp>| serde_json::to_value(&h.state().ui.shortcuts).unwrap();
    for name in ["Beta", "Alpha", "Beta"] {
        pick(&mut h, name);
        assert_eq!((h.state().ui.shortcut_sets.active_name(), in_force(&h)), (name, sets[name].clone()));
    }
    pick(&mut h, "SoundCraft");
    assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default());
    pick(&mut h, "Beta");
    click(&mut h, "OK");
    assert_eq!((h.state().ui.shortcut_sets.active_name(), in_force(&h)), ("Beta", sets["Beta"].clone()));
    assert_eq!(serde_json::to_value(&h.state().ui.shortcut_sets.sets).unwrap(), sets);
}

/// A change of a command this build does not know goes with its set: into force, out of it, and back.
#[test]
fn a_command_this_build_does_not_know_stays_in_its_set() {
    let film = json!({"Film": {"a.later_command": ["K"], "session.save": ["F9"]}});
    let mut app = demo();
    app.run("ui.set", json!({"shortcut_sets": {"sets": film}})).unwrap();
    set(&mut app, json!({"set": "Film"}));
    let mut h = dialog(app, "window.shortcuts");
    pick(&mut h, "SoundCraft");
    assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default());
    pick(&mut h, "Film");
    click(&mut h, "OK");
    assert_eq!(serde_json::to_value(&h.state().ui.shortcuts).unwrap(), film["Film"]);
    assert_eq!(serde_json::to_value(&h.state().ui.shortcut_sets).unwrap(), json!({"active": "Film", "sets": film}));
}

#[test]
fn a_set_picked_in_the_dialog_is_in_force_at_once_and_cancel_goes_back() {
    let own = keymap::default_of("session.save").map(str::to_owned);
    for (button, kept) in [("Cancel", false), ("OK", true)] {
        let mut h = dialog(with_film(), "window.shortcuts");
        pick(&mut h, "Film");
        assert_eq!(shortcut(h.state(), "session.save").as_deref(), Some("F9"), "in force before the dialog is closed");
        assert_eq!(h.state().ui.shortcut_sets.active_name(), "Film");
        click(&mut h, button);
        assert!(!h.state().ui.show_shortcuts);
        assert_eq!(shortcut(h.state(), "session.save") != own, kept, "{button}");
        assert_eq!(h.state().ui.shortcut_sets.active_name(), if kept { "Film" } else { "SoundCraft" }, "{button}");
    }
}

#[test]
fn the_dialog_makes_a_set_of_the_shortcuts_in_force() {
    let mut h = dialog(demo(), "window.shortcuts");
    edit(&mut h, "window.shortcuts");
    press(&mut h, CMD_ALT, Key::K);
    click(&mut h, "New Set…");
    // The field starts with a suggested name.
    h.get_by_role_and_label(Role::TextInput, "Name:").click();
    h.run_steps(2);
    press(&mut h, Modifiers::COMMAND, Key::A);
    h.event(Event::Text("Film".into()));
    h.run_steps(2);
    click(&mut h, "Create");
    let film = json!({"active": "Film", "sets": {"Film": {"window.shortcuts": ["Cmd+Alt+K"]}}});
    assert_eq!(serde_json::to_value(&h.state().ui.shortcut_sets).unwrap(), film);

    // Deleted, SoundCraft's own shortcuts are in force; Cancel takes all of it back.
    answer(&mut h, "Delete");
    assert!(says(&h, "Delete the set “Film”?"));
    answer(&mut h, "Delete");
    assert_eq!(h.state().ui.shortcut_sets, keymap::Sets::default());
    assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default());
    click(&mut h, "Cancel");
    assert_eq!(h.state().ui.shortcut_sets, keymap::Sets::default());
}

/// SoundCraft's own set cannot be changed: OK keeps what was changed there as a set of the person's.
#[test]
fn ok_keeps_changes_to_soundcrafts_own_shortcuts_as_a_new_set() {
    let mut h = dialog(demo(), "window.shortcuts");
    edit(&mut h, "window.shortcuts");
    press(&mut h, CMD_ALT, Key::K);
    assert_eq!(h.state().ui.shortcut_sets, keymap::Sets::default(), "not before OK");
    click(&mut h, "OK");
    let custom = json!({"active": "Custom", "sets": {"Custom": {"window.shortcuts": ["Cmd+Alt+K"]}}});
    assert_eq!(serde_json::to_value(&h.state().ui.shortcut_sets).unwrap(), custom);
    set(h.state_mut(), json!({"set": "SoundCraft"}));
    assert_eq!(shortcut(h.state(), "window.shortcuts"), None);
}

/// Cancel undoes what the person did in the dialog, and nothing a command did to the sets meanwhile.
#[test]
fn a_set_stored_by_a_command_stays_after_cancel() {
    let mut h = dialog(demo(), "window.shortcuts");
    edit(&mut h, "window.shortcuts");
    press(&mut h, CMD_ALT, Key::K);
    set(h.state_mut(), json!({"set": "Film", "store": true}));
    h.run_steps(3);
    click(&mut h, "Cancel");
    assert_eq!(shortcut(h.state(), "window.shortcuts"), None, "the person's change is undone");
    let film = &h.state().ui.shortcut_sets.sets["Film"];
    assert_eq!(film.shortcut_of("window.shortcuts").as_deref(), Some("Cmd+Alt+K"), "and is in the set the command stored");
}

/// The set a command deletes is the one in use in the dialog, but not in what Cancel goes back to.
#[test]
fn deleting_a_set_picked_in_the_dialog_leaves_the_one_cancel_goes_back_to() {
    let mut app = with_film();
    give(&mut app, "session.save", "F8");
    set(&mut app, json!({"set": "Music", "store": true}));
    set(&mut app, json!({"set": "Film"}));
    let mut h = dialog(app, "window.shortcuts");
    pick(&mut h, "Music");
    assert_eq!(shortcut(h.state(), "session.save").as_deref(), Some("F8"));
    set(h.state_mut(), json!({"delete": true}));
    assert_eq!(shortcut(h.state(), "session.save"), shortcut(&demo(), "session.save"), "the set in use is gone");
    h.run_steps(3);
    click(&mut h, "Cancel");
    let sets = &h.state().ui.shortcut_sets;
    assert_eq!((sets.active_name(), sets.names()), ("Film", vec!["SoundCraft", "Film"]));
    assert_eq!(shortcut(h.state(), "session.save").as_deref(), Some("F9"));
}

/// Cancel would lose what a command did to a set that only the dialog's changes have, so the command is refused until the
/// person answered the dialog.
#[test]
fn a_set_renamed_in_the_dialog_is_not_a_commands_to_change_until_ok() {
    let mut h = dialog(with_film(), "window.shortcuts");
    pick(&mut h, "Film");
    click(&mut h, "Rename…");
    h.get_by_role_and_label(Role::TextInput, "Name:").click();
    h.run_steps(2);
    press(&mut h, Modifiers::COMMAND, Key::A);
    h.event(Event::Text("Sound".into()));
    h.run_steps(2);
    click(&mut h, "Rename");
    let renamed = h.state().ui.shortcut_sets.clone();
    assert_eq!(renamed.names(), ["SoundCraft", "Sound"]);
    // Writing it to a file changes nothing in either state.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sound.json");
    set(h.state_mut(), json!({"set": "Sound", "export": path}));
    assert!(std::fs::read_to_string(&path).unwrap().contains("\"Sound\""));
    // The set of that file would be Sound 2 beside it, and Sound after Cancel.
    let calls =
        [json!({"set": "Sound", "rename": "Music"}), json!({"set": "Sound"}), json!({"set": "Sound", "delete": true}), json!({"import": path})];
    for call in calls {
        let refused = h.state_mut().run("ui.shortcut_set", call.clone()).unwrap_err().to_string();
        assert!(refused.contains("press OK or Cancel there"), "{call}: {refused}");
        assert_eq!(h.state().ui.shortcut_sets, renamed, "{call}");
        assert_eq!(shortcut(h.state(), "session.save").as_deref(), Some("F9"), "{call}");
    }
    h.run_steps(3);
    click(&mut h, "OK");
    assert_eq!(set(h.state_mut(), json!({"import": path}))["sets"], json!(["SoundCraft", "Sound", "Sound 2"]));
    assert_eq!(set(h.state_mut(), json!({"set": "Sound", "rename": "Music"}))["sets"], json!(["SoundCraft", "Music", "Sound 2"]));
}

/// The person's next press of a key runs a command with their own rights, so which set is in force is theirs to say.
#[test]
fn an_agent_picks_stores_and_imports_no_set() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut h = dialog(with_film().with_control(rx), "window.shortcuts");
    let before = h.state().ui.shortcut_sets.clone();
    for (role, name) in [(Role::ComboBox, "Set:"), (Role::ListBoxOption, "Film")] {
        let at = h.get_by_role_and_label(role, name).rect().center();
        assert_eq!(agent_sends(&mut h, &tx, "ui.click", json!({"x": at.x, "y": at.y}))["ok"], true, "{name}");
    }
    assert_eq!(h.state().ui.shortcuts, keymap::Rebinds::default(), "the agent's click picked no set");
    assert_eq!(h.state().ui.shortcut_sets, before);
    assert!(h.state().ui.status.contains("Only you can change them"), "{}", h.state().ui.status);
    pick(&mut h, "Film");
    assert_eq!(h.state().ui.shortcut_sets.active_name(), "Film", "the person's own click does");

    // OK keeps shortcuts that no set holds in a set of the person's. After an agent's OK there is none.
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = demo().with_control(rx);
    give(&mut app, "session.save", "F9");
    let mut h = dialog(app, "window.shortcuts");
    let at = h.get_by_role_and_label(Role::Button, "OK").rect().center();
    agent_sends(&mut h, &tx, "ui.click", json!({"x": at.x, "y": at.y}));
    assert!(!h.state().ui.show_shortcuts, "with nothing changed the dialog closes");
    assert_eq!(h.state().ui.shortcut_sets, keymap::Sets::default());
    assert_eq!(shortcut(h.state(), "session.save").as_deref(), Some("F9"));

    // Its click on Import… asks for no file.
    let (tx, rx) = std::sync::mpsc::channel();
    let services = Services { pick_open: Some(Box::new(|_, _| panic!("a file is asked for"))), ..Services::default() };
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services).with_control(rx);
    let mut h = dialog(app, "window.shortcuts");
    let at = h.get_by_role_and_label(Role::Button, "Import…").rect().center();
    agent_sends(&mut h, &tx, "ui.click", json!({"x": at.x, "y": at.y}));
    assert!(h.state().ui.status.contains("Only you can change them"), "{}", h.state().ui.status);
}

#[test]
fn a_set_goes_to_a_file_and_comes_back_from_it() {
    let folder = Folder::new("round");
    let file = folder.0.join("Film.json");
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, picking(&file));
    app.ui.shortcut_sets = with_film().ui.shortcut_sets;
    set(&mut app, json!({"set": "Film"}));
    let mut h = dialog(app, "window.shortcuts");
    click(&mut h, "Export…");
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!((&written["format"], &written["name"]), (&json!("craft-keymap"), &json!("Film")));
    assert!(h.state().ui.status.contains("Film.json"), "{}", h.state().ui.status);

    // The name is taken, so it comes back under another, in force until Cancel.
    click(&mut h, "Import…");
    assert_eq!(h.state().ui.shortcut_sets.active_name(), "Film 2");
    let sets = &h.state().ui.shortcut_sets.sets;
    assert_eq!(sets["Film 2"], sets["Film"]);
    click(&mut h, "Cancel");
    assert_eq!(h.state().ui.shortcut_sets.names(), ["SoundCraft", "Film"]);

    // The command does the same, and writes over a file only when it is told to.
    let path = file.to_str().unwrap();
    let refused = h.state_mut().run("ui.shortcut_set", json!({"export": path})).unwrap_err();
    assert!(refused.to_string().contains("already exists"), "{refused}");
    set(h.state_mut(), json!({"export": path, "replace": true}));
    let added = set(h.state_mut(), json!({"import": path}));
    assert_eq!(added, json!({"set": "Film 2", "modified": false, "sets": ["SoundCraft", "Film", "Film 2"]}));
}

/// A file from elsewhere: a command that keeps its keys keeps them, one this build does not know stays, and a shortcut
/// that cannot be pressed here is left out and named.
#[test]
fn a_file_from_elsewhere_follows_the_rules_of_a_changed_shortcut() {
    let folder = Folder::new("elsewhere");
    let file = folder.0.join("Theirs.json");
    let write = |overrides: Value| {
        let set = json!({"format": "craft-keymap", "version": 1, "name": "Theirs", "overrides": overrides});
        std::fs::write(&file, set.to_string()).unwrap();
    };
    write(
        json!({"session.save": "F9", "edit.tool": "K", "a.later_command": "Cmd+Alt+F8", "session.save_as": "Cmd+Hyper+Q", "session.new": "Cmd+MMB"}),
    );
    let theirs = json!({"active": "Theirs", "sets": {"Theirs": {"session.save": ["F9"], "a.later_command": ["Cmd+Alt+F8"]}}});
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, picking(&file));
    let added = set(&mut app, json!({"import": file.to_str().unwrap()}));
    assert_eq!(added["left_out"], json!(["Cmd+MMB", "Cmd+Hyper+Q"]));
    assert_eq!(serde_json::to_value(&app.ui.shortcut_sets).unwrap(), theirs);
    set(&mut app, json!({"delete": true}));

    let mut h = dialog(app, "window.shortcuts");
    click(&mut h, "Import…");
    assert_eq!(serde_json::to_value(&h.state().ui.shortcut_sets).unwrap(), theirs);
    assert!(says(&h, "cannot be pressed here: Cmd+MMB, Cmd+Hyper+Q"), "the dialog names what it left out");

    // Keys given to two commands, and a file that is no set: nothing changes, and the dialog says why.
    write(json!({"session.save": "F9", "window.shortcuts": "F9"}));
    let before = h.state().ui.shortcut_sets.clone();
    click(&mut h, "Import…");
    assert!(says(&h, "is given to both"));
    std::fs::write(&file, r#"{"tracks": []}"#).unwrap();
    click(&mut h, "Import…");
    assert!(!says(&h, "is given to both") && says(&h, "craft-keymap"));
    assert_eq!(h.state().ui.shortcut_sets, before);
}

/// Keys with a Mac's Control are none on Windows, so there a set with nothing else looks like one that leaves the command
/// without any. A file with such a set brings no keys of the other along.
#[test]
fn an_imported_set_is_no_copy_of_one_that_looks_the_same() {
    let folder = Folder::new("alike");
    let file = folder.0.join("Empty.json");
    let overrides = json!([{"command": "session.save_as", "keys": []}]);
    std::fs::write(&file, json!({"format": "craft-keymap", "version": 1, "name": "Empty", "overrides": overrides}).to_string()).unwrap();
    let alpha = json!({"session.save_as": ["Ctrl+F8"]});
    let open = || {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, picking(&file));
        app.ui = serde_json::from_value(json!({"shortcuts": alpha, "shortcut_sets": {"active": "Alpha", "sets": {"Alpha": alpha}}})).unwrap();
        let mut h = harness(app);
        h.ctx.set_os(egui::os::OperatingSystem::Windows);
        h.state_mut().ui.show_shortcuts = true;
        h.run_steps(3);
        h
    };
    let empty = json!({"session.save_as": []});
    let is_in_force = |h: &Harness<'_, SoundApp>| {
        let ui = &h.state().ui;
        assert_eq!(ui.shortcut_sets.active_name(), "Empty");
        assert_eq!(serde_json::to_value(&ui.shortcut_sets.sets["Empty"]).unwrap(), empty);
        assert_eq!(serde_json::to_value(&ui.shortcuts).unwrap(), empty);
        assert_eq!(serde_json::to_value(&ui.shortcut_sets.sets["Alpha"]).unwrap(), alpha);
    };
    let mut h = open();
    click(&mut h, "Import…");
    is_in_force(&h);
    click(&mut h, "OK");
    is_in_force(&h);
    let mut h = open();
    set(h.state_mut(), json!({"import": file.to_str().unwrap()}));
    is_in_force(&h);
}

/// Recalling a window configuration arranges the windows: the sets stay, as the shortcuts do.
#[test]
fn recalling_a_window_configuration_keeps_the_sets() {
    let mut app = with_film();
    let sets = app.ui.shortcut_sets.clone();
    windows::recall_configuration(&mut app, &serde_json::to_value(&demo().ui).unwrap()).unwrap();
    assert_eq!(app.ui.shortcut_sets, sets);
}
