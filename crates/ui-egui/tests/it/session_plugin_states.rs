//! A session that is opened brings the settings of its hosted plugins with it.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_engine::autosave::{Autosaver, leftovers};
use soundcraft_model::b64;
use soundcraft_playback::Player;
use soundcraft_ui_egui::{Services, SoundApp};

/// The test CLAP gain's state: its gain, then its mode, as little-endian f64s.
fn gain_state(gain: f64) -> Vec<u8> {
    [gain, 0.0].into_iter().flat_map(f64::to_le_bytes).collect()
}

/// The app with a real player, and two sessions saved in `dir`: the gain plugin in the same slot of the same track, at
/// 0.5 in the first and at 1.5 in the second.
fn two_sessions(dir: &std::path::Path) -> (SoundApp, [String; 2]) {
    two_sessions_with(dir, |e, gain| {
        e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap();
        e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
        e.execute("mix.insert_state", &json!({"track": "Vox", "slot": "a", "state": b64::encode(&gain_state(gain))})).unwrap();
    })
}

/// The app with a real player, and two sessions saved in `dir`, as `set_up` makes them for 0.5 and for 1.5.
fn two_sessions_with(dir: &std::path::Path, set_up: impl Fn(&mut Engine, f64)) -> (SoundApp, [String; 2]) {
    crate::track_preset_state::install_clap_fixture();
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let paths = [("First", 0.5), ("Second", 1.5)].map(|(name, value)| {
        let mut e = Engine::default();
        set_up(&mut e, value);
        let path = dir.join(format!("{name}.scraft")).to_string_lossy().into_owned();
        e.execute("session.save_as", &json!({"path": path})).unwrap();
        path
    });
    let e = Engine::default();
    let player = Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    (SoundApp::new(e, Some(player), Services::default()), paths)
}

/// What the app does each frame after a document change: hand the session to the player.
fn next_frame(app: &SoundApp) {
    app.player().unwrap().update_session(app.engine.session_arc(), app.engine.state_generations());
}

/// The settings of the live plugin.
fn live(app: &SoundApp) -> Vec<u8> {
    let mut states = app.player().unwrap().capture_states();
    assert_eq!(states.len(), 1);
    states.remove(0).2
}

/// The settings a save would write.
fn stored(app: &SoundApp) -> Option<Vec<u8>> {
    app.engine.session().tracks[0].mixer.inserts[0].as_ref()?.state_bytes()
}

#[test]
fn a_session_opened_after_another_plays_and_saves_its_own_plugin_settings() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-{}", std::process::id()));
    let (mut app, [first, second]) = two_sessions(&dir);
    for (path, gain) in [(&first, 0.5), (&second, 1.5), (&first, 0.5)] {
        app.run("session.open", json!({"path": path})).unwrap();
        next_frame(&app);
        assert_eq!(live(&app), gain_state(gain), "the plugin plays with the settings in {path}");
        app.capture_plugin_states();
        assert_eq!(stored(&app), Some(gain_state(gain)));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A save can come before the frame that hands the player the session (#3036).
#[test]
fn a_save_right_after_a_session_is_opened_keeps_its_plugin_settings() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-save-{}", std::process::id()));
    let (mut app, [first, second]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    app.run("session.open", json!({"path": second})).unwrap();
    app.run("session.save", json!({})).unwrap();
    assert_eq!(stored(&app), Some(gain_state(1.5)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same for unsaved work that an earlier run left behind.
#[test]
fn a_session_recovered_after_another_was_open_keeps_its_plugin_settings() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-recover-{}", std::process::id()));
    let (mut app, [first, second]) = two_sessions(&dir);
    let mut lost = Engine::default();
    lost.execute("session.open", &json!({"path": second})).unwrap();
    let autosaves = dir.join("Autosave");
    Autosaver::new(autosaves.clone()).write(lost.session_arc(), None, None);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    app.recover(&leftovers(&autosaves)[0]);
    app.capture_plugin_states();
    assert_eq!(stored(&app), Some(gain_state(1.5)), "{}", app.ui.status);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reverting_a_session_brings_back_its_plugin_settings() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-revert-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    // The plugin's settings were changed in its own editor.
    let vox = app.engine.session().tracks[0].id;
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(gain_state(1.5))));
    app.capture_plugin_states();
    assert_eq!(stored(&app), Some(gain_state(1.5)));
    app.run("session.revert", json!({})).unwrap();
    next_frame(&app);
    assert_eq!(live(&app), gain_state(0.5));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An editor that reports one edit.
struct OneEdit(Option<(String, f32)>);

impl soundcraft_dsp::PluginEditor for OneEdit {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        false
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        self.0.take().into_iter().collect()
    }
}

/// The editor of the session before can report its last edit when the next session is open already.
#[test]
fn an_edit_in_an_instrument_of_the_session_before_stays_out_of_the_session_opened() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-edit-{}", std::process::id()));
    let (mut app, [first, second]) = two_sessions_with(&dir, |e, volume| {
        e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap();
        e.execute("mix.instrument", &json!({"track": "Keys", "plugin": "clap:org.soundcraft.test.synth"})).unwrap();
        e.execute("mix.insert_params", &json!({"track": "Keys", "slot": "instrument", "params": {"12": volume}})).unwrap();
    });
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    let keys = app.engine.session().tracks[0].id;
    app.player().unwrap().set_editor(keys, soundcraft_mix::INSTRUMENT_SLOT, Box::new(OneEdit(Some(("12".into(), 1.0)))));
    app.run("session.open", json!({"path": second})).unwrap();
    // The frame that polls the editors and then hands the player the session.
    let mut h = egui_kittest::Harness::new_ui_state(|ui, app: &mut SoundApp| app.logic(ui.ctx()), app);
    h.run_steps(2);
    let app = h.state_mut();
    app.capture_plugin_states();
    assert_eq!(app.engine.session().tracks[0].instrument.as_ref().unwrap().params.get("12"), Some(&1.5));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The app with the first session open and its plugin silent when asked for its settings.
fn with_a_silent_plugin(dir: &std::path::Path) -> SoundApp {
    let (mut app, [first, _]) = two_sessions(dir);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    let vox = app.engine.session().tracks[0].id;
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| None));
    app
}

/// The status line says that the plugin on Vox was saved with older settings.
fn told(app: &SoundApp) -> bool {
    app.ui.status.contains("could not be read") && app.ui.status.contains("on Vox")
}

#[test]
fn every_save_says_which_plugin_did_not_hand_over_its_settings() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-unread-{}", std::process::id()));
    let mut app = with_a_silent_plugin(&dir);
    for (id, params) in [
        ("session.save", json!({})),
        ("session.save_as", json!({"path": dir.join("As.scraft")})),
        ("session.save_copy", json!({"path": dir.join("Copy.scraft")})),
        ("session.save_template", json!({"path": dir.join("Template.scraft")})),
    ] {
        app.ui.status.clear();
        app.ui.announcement.clear();
        let reply = app.run(id, params).unwrap();
        assert!(told(&app), "{id}: {:?}", app.ui.status);
        assert_eq!(app.ui.announcement, app.ui.status, "{id}: a screen reader hears it");
        assert_eq!(reply["unread_plugins"][0]["track"], "Vox", "{id}: {reply}");
        assert!(reply["warning"].as_str().is_some_and(|w| w.contains("on Vox")), "{id}: {reply}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_save_that_reads_the_settings_takes_the_note_away() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-reread-{}", std::process::id()));
    let mut app = with_a_silent_plugin(&dir);
    app.run("session.save", json!({})).unwrap();
    assert!(told(&app));
    let vox = app.engine.session().tracks[0].id;
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(gain_state(1.5))));
    let reply = app.run("session.save", json!({})).unwrap();
    assert!(app.ui.status.is_empty(), "{:?}", app.ui.status);
    assert!(reply.get("unread_plugins").is_none() && reply.get("warning").is_none(), "{reply}");
    // Another message isn't the note's to clear.
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| None));
    app.run("session.save", json!({})).unwrap();
    app.ui.status = "Something else".into();
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(gain_state(1.5))));
    app.run("session.save", json!({})).unwrap();
    assert_eq!(app.ui.status, "Something else");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The note is about the session that was saved: it goes with it, and another message stays.
#[test]
fn the_note_goes_with_its_session() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-gone-{}", std::process::id()));
    for (id, params) in [("session.close", json!({})), ("session.new", json!({"sample_rate": 48000}))] {
        for other in [None, Some("Something else")] {
            let mut app = with_a_silent_plugin(&dir);
            app.run("session.save", json!({})).unwrap();
            assert!(told(&app), "{id}: {:?}", app.ui.status);
            if let Some(other) = other {
                app.ui.status = other.into();
            }
            app.run(id, params.clone()).unwrap();
            assert!(!told(&app), "{id}: {:?}", app.ui.status);
            assert!(other.is_none_or(|other| app.ui.status == other), "{id}: {:?}", app.ui.status);
            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

/// The save dialog closes and the window draws on: nothing puts another message over the note.
#[test]
fn the_note_stays_after_the_save_dialog_closes() {
    use soundcraft_ui_egui::dialogs::Dialog;
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-note-{}", std::process::id()));
    for id in ["session.save_as", "session.save_copy"] {
        let mut app = with_a_silent_plugin(&dir);
        soundcraft_ui_egui::menus::invoke_menu(&mut app, id, "");
        let Some(Dialog::PathPrompt { path, .. }) = &mut app.dialogs.open else { panic!("no save prompt: {:?}", app.dialogs.open) };
        *path = dir.join("Dialog.scraft").to_string_lossy().into_owned();
        let mut h = egui_kittest::Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(3);
        h.key_press(egui::Key::Enter);
        h.run_steps(20);
        assert!(h.state().dialogs.open.is_none(), "{id}: {:?}", h.state().dialogs.open);
        assert!(dir.join("Dialog.scraft").exists(), "{id}");
        assert!(told(h.state()), "{id}: {:?}", h.state().ui.status);
        drop(h);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Save, chosen because the session is about to close, keeps it open when a plugin didn't hand over its settings, or
/// nobody would see the note. Closing again goes through without a question: the session is saved.
#[test]
fn a_close_that_saved_older_plugin_settings_waits_until_that_was_said() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-close-{}", std::process::id()));
    let mut app = with_a_silent_plugin(&dir);
    app.run("mix.mute", json!({"track": "Vox"})).unwrap();
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(egui::vec2(1600.0, 1000.0))
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    let close = |h: &mut egui_kittest::Harness<'_, SoundApp>| {
        soundcraft_ui_egui::menus::invoke_menu(h.state_mut(), "session.close", "File > Close Session");
        h.run_steps(4);
    };
    close(&mut h);
    assert_eq!(h.state().dialogs.open_name(), Some("save_changes"));
    h.get_by_label("Save").click();
    h.run_steps(4);
    let app = h.state();
    assert!(told(app), "{:?}", app.ui.status);
    assert_eq!(app.engine.session().tracks.len(), 1, "the session stays open");
    assert!(app.dialogs.open_name().is_none() && !app.engine.is_dirty());

    close(&mut h);
    assert!(h.state().dialogs.open_name().is_none(), "nothing left to ask");
    assert!(h.state().engine.session().tracks.is_empty(), "closed");
    let _ = std::fs::remove_dir_all(&dir);
}
