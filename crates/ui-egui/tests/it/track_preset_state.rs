//! Track presets, copies, Undo and a new audio device take the hosted plugin's current state, not
//! the one the session last stored.

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Insert, TrackId, TrackKind, b64};
use soundcraft_playback::Player;
use soundcraft_ui_egui::{Services, SoundApp};

pub(crate) fn install_clap_fixture() {
    let _hosts = crate::plugin_manager::scanning_hosts();
    crate::common::fixture_dir();
}

#[test]
fn track_preset_captures_live_plugin_state_before_serializing() {
    install_clap_fixture();
    let mut engine = Engine::default();
    let track = engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    engine.session_mut().track_mut(track).unwrap().mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.gain"));
    let player = Player::new(engine.session_arc());
    let states = player.capture_states();
    assert_eq!(states.len(), 1, "the synthetic CLAP plugin must load even without an audio device");
    assert_eq!((states[0].0, states[0].1), (track, 0));
    let live = states[0].2.clone();

    // The model still holds the earlier capture while the live plugin has its current settings.
    let stale: Vec<u8> = [0.25_f64, 0.0].into_iter().flat_map(f64::to_le_bytes).collect();
    assert_ne!(live, stale);
    engine.session_mut().track_mut(track).unwrap().mixer.inserts[0].as_mut().unwrap().set_state_bytes(&stale);
    let mut app = SoundApp::new(engine, Some(player), Services::default());
    assert_eq!(app.engine.session().track(track).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes(), Some(stale));

    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("track-preset-state-{}.json", std::process::id()));
    app.run("track.save_preset", json!({"track": track.0, "path": path.to_string_lossy()})).unwrap();
    let preset: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    std::fs::remove_file(path).unwrap();
    assert_eq!(preset["mixer"]["inserts"][0]["state"], b64::encode(&live), "the preset must contain the current hosted state");
}

/// An app with the test CLAP plugin on insert A of a track, playing with settings the session
/// doesn't know of yet: the track, and the plugin's state now.
fn app_with_a_plugin_ahead_of_the_session() -> (SoundApp, TrackId, Vec<u8>) {
    install_clap_fixture();
    let mut engine = Engine::default();
    let track = engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Vox"));
    engine.session_mut().track_mut(track).unwrap().mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.gain"));
    let player = Player::new(engine.session_arc());
    let live = player.capture_states().remove(0).2;
    let stale: Vec<u8> = [0.25_f64, 0.0].into_iter().flat_map(f64::to_le_bytes).collect();
    engine.session_mut().track_mut(track).unwrap().mixer.inserts[0].as_mut().unwrap().set_state_bytes(&stale);
    (SoundApp::new(engine, Some(player), Services::default()), track, live)
}

fn stored(app: &SoundApp, track: TrackId) -> Option<Vec<u8>> {
    app.engine.session().track(track)?.mixer.inserts[0].as_ref()?.state_bytes()
}

#[test]
fn a_duplicated_track_gets_the_settings_its_plugin_plays_with() {
    let (mut app, track, live) = app_with_a_plugin_ahead_of_the_session();
    let copy = app.run("track.duplicate", json!({"tracks": [track.0]})).unwrap()["tracks"][0].as_u64().unwrap();
    assert_eq!(stored(&app, TrackId(copy)), Some(live));
}

#[test]
fn undo_brings_a_removed_plugin_back_with_the_settings_it_had() {
    let preset = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("empty-preset-{}.json", std::process::id()));
    let path = preset.to_string_lossy().into_owned();
    let mut plain = SoundApp::new(Engine::default(), None, Services::default());
    plain.run("track.new", json!({"name": "Plain", "format": "stereo"})).unwrap();
    plain.run("track.save_preset", json!({"track": "Plain", "path": path})).unwrap();
    for (id, params) in [
        ("track.delete", json!({"tracks": ["Vox"]})),
        ("mix.insert_remove", json!({"track": "Vox", "slot": "a"})),
        ("mix.insert", json!({"track": "Vox", "slot": "a", "plugin": "gain"})),
        ("track.load_preset", json!({"tracks": ["Vox"], "path": path})),
    ] {
        let (mut app, track, live) = app_with_a_plugin_ahead_of_the_session();
        app.run(id, params).unwrap();
        let held = app.engine.session().track(track).and_then(|t| t.mixer.inserts[0].as_ref()).map(|i| i.plugin.clone());
        assert_ne!(held.as_deref(), Some("clap:org.soundcraft.test.gain"), "{id} takes the plugin away");
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(stored(&app, track), Some(live), "{id}");
    }
    std::fs::remove_file(preset).unwrap();
}

#[test]
fn a_new_audio_device_keeps_the_settings_plugins_play_with() {
    let (mut app, track, live) = app_with_a_plugin_ahead_of_the_session();
    app.reconnect_audio();
    assert_eq!(app.player().unwrap().capture_states(), vec![(track, 0, live)]);
}

/// A copy made without inserts doesn't touch the plugins it leaves behind.
#[test]
fn a_track_duplicated_without_inserts_leaves_its_plugins_settings_alone() {
    let (mut app, track, live) = app_with_a_plugin_ahead_of_the_session();
    let before = stored(&app, track);
    app.run("track.duplicate", json!({"tracks": [track.0], "inserts": false})).unwrap();
    assert_eq!(stored(&app, track), before);
    assert_ne!(before, Some(live));
}

/// A plugin that gives a state it then refuses doesn't take the usable one the session held.
#[test]
fn a_new_audio_device_keeps_the_stored_state_a_plugin_refuses_the_settings_for() {
    let (mut app, track, live) = app_with_a_plugin_ahead_of_the_session();
    let before = stored(&app, track);
    assert_ne!(before, Some(live));
    app.player().unwrap().set_state_reader(track, 0, Box::new(|| Some(vec![0xff; 16])));
    app.reconnect_audio();
    assert_eq!(stored(&app, track), before);
}
