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

/// A plugin that saves a setting another way than it takes it (the gain's mode B) sounds the same
/// after its session was saved and opened again: once it played with the stored values, its state
/// holds them, and they are not sent on top.
#[test]
fn a_plugin_sounds_the_same_after_its_session_is_opened_again() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-sound-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions_with(&dir, |e, gain| {
        e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap();
        let params = json!({"7": gain, "3": 1.0});
        e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "clap:org.soundcraft.test.gain", "params": params})).unwrap();
    });
    // Its gain as it plays, from the state of an instance made for a bounce: half of it.
    let plays = |app: &SoundApp| {
        let ins = app.engine.session().tracks[0].mixer.inserts[0].clone().unwrap();
        ins.state_bytes().map(|s| 2.0 * f64::from_le_bytes(s[..8].try_into().unwrap()))
    };
    let holds = |app: &SoundApp| {
        let s = app.engine.session();
        soundcraft_mix::settled_values(s, s.tracks[0].id, 0).len() == 2
    };
    app.run("session.open", json!({"path": first})).unwrap();
    for _ in 0..2 {
        next_frame(&app);
        app.player().unwrap().play(0, None, None);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !holds(&app) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
            app.capture_plugin_states();
        }
        assert!(holds(&app), "the state goes with the values stored");
        assert_eq!(plays(&app), Some(0.5));
        app.player().unwrap().stop();
        app.run("session.save", json!({})).unwrap();
        assert!(!app.engine.is_dirty());
        app.run("session.open", json!({"path": first})).unwrap();
        assert!(holds(&app), "also in the file");
    }
    next_frame(&app);
    app.player().unwrap().play(0, None, None);
    std::thread::sleep(std::time::Duration::from_millis(300));
    app.capture_plugin_states();
    assert_eq!(plays(&app), Some(0.5), "nothing was sent on top");
    let _ = std::fs::remove_dir_all(&dir);
}
