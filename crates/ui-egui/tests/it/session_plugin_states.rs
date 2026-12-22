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
    crate::track_preset_state::install_clap_fixture();
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let paths = [("First", 0.5), ("Second", 1.5)].map(|(name, gain)| {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap();
        e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
        e.execute("mix.insert_state", &json!({"track": "Vox", "slot": "a", "state": b64::encode(&gain_state(gain))})).unwrap();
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
    app.player.as_ref().unwrap().update_session(app.engine.session_arc(), app.engine.state_generations());
}

/// The settings of the live plugin.
fn live(app: &SoundApp) -> Vec<u8> {
    let mut states = app.player.as_ref().unwrap().capture_states();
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

/// Recovering writes a new autosave before the player has the session, and then drops the one it came from.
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
    app.player.as_ref().unwrap().set_state_reader(vox, 0, Box::new(|| Some(gain_state(1.5))));
    app.capture_plugin_states();
    assert_eq!(stored(&app), Some(gain_state(1.5)));
    app.run("session.revert", json!({})).unwrap();
    next_frame(&app);
    assert_eq!(live(&app), gain_state(0.5));
    let _ = std::fs::remove_dir_all(&dir);
}
