//! Why something was refused or failed is shown on the status line, away from the focus: screen readers hear it too (#1899), once.

use egui::accesskit::{Live, Role};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_engine::demo::demo_engine;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::localization::Language;
use soundcraft_ui_egui::menus::{self, dynamic};
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness(engine: Engine, set: impl FnOnce(&mut SoundApp)) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(engine, None, Services::default());
    set(&mut app);
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

/// The live regions that say `words`, by node: the same words said again are a new node.
fn saying(h: &Harness<'_, SoundApp>, words: &str) -> Vec<String> {
    let nodes = h.query_all_by_label_contains(words).map(|n| n.accesskit_node());
    nodes.filter(|n| n.data().live().is_some_and(|live| live != Live::Off)).map(|n| format!("{:?}", n.id())).collect()
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    for pressed in [true, false] {
        h.event(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
}

/// A template or a session that isn't there.
fn gone() -> String {
    std::env::temp_dir().join("soundcraft-refusals-heard").join("Gone.scraft").to_string_lossy().into_owned()
}

#[test]
fn a_refused_command_is_heard_each_time_it_is_refused() {
    for window in [MainWindow::Edit, MainWindow::Mix] {
        let mut h = harness(demo_engine(), |app| app.ui.window = window);
        let mut heard = Vec::new();
        for _ in 0..2 {
            let before = h.state().ui.announcements;
            h.state_mut().run("track.rename", json!({"track": "Kick", "name": "Keys"})).unwrap_err();
            h.run_steps(2);
            assert_eq!(h.state().ui.announcements, before + 1, "{window:?}: one announcement per refusal");
            let said = saying(&h, "a track named `Keys` already exists");
            assert_eq!(said.len(), 1, "{window:?}: {said:?}");
            heard.extend(said);
        }
        assert_ne!(heard[0], heard[1], "{window:?}: the second refusal is a node of its own");
    }
}

#[test]
fn a_refusal_from_a_dialog_or_a_menu_is_heard_in_the_interface_language() {
    let heard = |h: &Harness<'_, SoundApp>, words: &str| assert_eq!(saying(h, words).len(), 1, "{}", h.state().ui.status);
    // Rename Track, with the name of another track.
    let mut h = harness(demo_engine(), |app| {
        app.ui.language = Language::Spanish;
        let kick = app.engine.session().track_by_name("Kick").unwrap().id;
        app.dialogs.open_rename_track(kick, "Kick");
    });
    h.event(Event::Text("Keys".into()));
    h.run_steps(1);
    press(&mut h, Key::Enter);
    heard(&h, "ya existe una pista llamada `Keys`");
    // A recent session with a folder in its place.
    let mut h = harness(demo_engine(), |app| app.ui.language = Language::Spanish);
    dynamic::run(h.state_mut(), &dynamic::Action::OpenRecent(std::env::temp_dir().to_string_lossy().into_owned()));
    h.run_steps(2);
    heard(&h, "no es un archivo normal");
    // Transpose, with nothing selected.
    let mut h = harness(demo_engine(), |app| {
        app.ui.language = Language::Spanish;
        app.run("edit.select", json!({"tracks": [], "clips": []})).unwrap();
        menus::invoke_menu(app, "event.transpose", "Event > Transpose...");
    });
    press(&mut h, Key::Enter);
    heard(&h, "`event.transpose` no está disponible");
    // A plugin picked for a slot of a VCA Master, which takes none.
    let plugin = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
    let mut engine = Engine::default();
    engine.execute("track.new", &json!({"name": "Group", "kind": "vca"})).unwrap();
    let mut h = harness(engine, |app| {
        app.ui.language = Language::Spanish;
        app.ui.window = MainWindow::Mix;
    });
    let slot = Language::Spanish.text("Insert {} for {}").replacen("{}", "A", 1).replacen("{}", "Group", 1);
    h.get_by_label(&slot).click_secondary();
    h.run_steps(3);
    h.get_by_label_contains(Language::Spanish.text(&format!("{:?}", plugin.category))).hover();
    h.run_steps(3);
    h.get_by_label(plugin.name).click();
    h.run_steps(3);
    heard(&h, "parámetros no válidos para `mix.insert`");
}

/// What the window says itself, without a command or after one.
#[test]
fn a_refusal_of_the_window_itself_is_heard() {
    let open_recent = |app: &mut SoundApp| dynamic::run(app, &dynamic::Action::OpenRecent(gone()));
    let clip_gain = |app: &mut SoundApp| {
        app.run("edit.select", json!({"tracks": [], "clips": []})).unwrap();
        menus::invoke_menu(app, "ui.clip_gain_dialog", "Clip > Clip Gain > Adjust Clip Gain...");
    };
    // Refused before it reaches the session: keys saved for a feature that isn't built, and an export, which works on a copy.
    let unbuilt = |app: &mut SoundApp| assert!(menus::invoke_shortcut_dialog(app, "track.object"));
    let export = |app: &mut SoundApp| assert!(app.run("file.bounce_mix", json!({})).is_err());
    let refused: [(&str, &dyn Fn(&mut SoundApp)); 4] =
        [("Could not open", &open_recent), ("Select an audio clip.", &clip_gain), ("isn't available yet", &unbuilt), ("`file.bounce_mix`", &export)];
    for (words, act) in refused {
        let mut h = harness(demo_engine(), |_| {});
        act(h.state_mut());
        h.run_steps(2);
        assert_eq!(saying(&h, words).len(), 1, "{words}: {}", h.state().ui.status);
    }
}

/// These say it in a live region of their own, where it happened.
#[test]
fn a_refusal_that_is_said_where_it_happened_is_not_said_again() {
    // The MIDI Editor: a tool with nothing to do on the neck, and a fret while the insertion point is outside the clip.
    let mut h = harness(demo_engine(), |app| {
        app.ui.show_midi_editor = true;
        let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 192_000})).unwrap()["clip"].clone();
        app.run("edit.select", json!({"clips": [clip]})).unwrap();
        app.run("transport.locate", json!({"at": 10_000_000})).unwrap();
        app.run("midi.editor_view", json!({"view": "fretboard"})).unwrap();
    });
    h.get_by_role_and_label(Role::RadioButton, "Erase").focus();
    h.run_steps(2);
    press(&mut h, Key::Space);
    assert_eq!(saying(&h, "the Erase tool does nothing in the Fretboard view").len(), 1, "{}", h.state().ui.status);
    h.get_by_role_and_label(Role::Button, "E4 · string 1 (E4), fret 0").focus();
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert_eq!(saying(&h, "the insertion point is outside the clip").len(), 1, "{}", h.state().ui.status);
    // New Session, with a template that isn't there.
    let mut h = harness(demo_engine(), |app| {
        app.dialogs.open = Some(Dialog::NewSession { name: "Song B".into(), sample_rate: 48_000, demo: false, template: gone() });
    });
    h.get_by_role_and_label(Role::Button, "Create").focus();
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert_eq!(saying(&h, "cannot use the template").len(), 1, "{}", h.state().ui.status);
}

/// A disk that can't be written fails again after every edit: screen readers hear of it once, not over and over.
#[test]
fn a_failing_autosave_is_heard_once() {
    let blocked = std::env::temp_dir().join(format!("soundcraft-autosave-heard-{}", std::process::id()));
    std::fs::write(&blocked, "a file where the autosave folder should be").unwrap();
    let mut h = harness(demo_engine(), |app| app.autosave_dir = Some(blocked.clone()));
    let before = h.state().ui.announcements;
    for edit in 0..3 {
        h.state_mut().run("track.new", json!({"kind": "audio"})).unwrap();
        h.state_mut().ui.status = "Something else".into();
        for _ in 0..200 {
            h.run_steps(1);
            if h.state().ui.status.starts_with("Autosave failed") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        h.run_steps(10);
        assert_eq!(saying(&h, "Autosave failed").len(), 1, "edit {edit}: {}", h.state().ui.status);
        assert_eq!(h.state().ui.announcements, before + 1, "edit {edit}");
    }
    std::fs::remove_file(&blocked).unwrap();
}
