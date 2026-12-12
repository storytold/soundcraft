//! Track presets capture the hosted plugin's current state before writing the model.

#[path = "../../../clap-host/tests/common/mod.rs"]
mod common;

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Insert, TrackKind, b64};
use soundcraft_playback::Player;
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn track_preset_captures_live_plugin_state_before_serializing() {
    common::fixture_dir();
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

#[test]
fn save_copy_control_drain_ignores_removed_and_replaced_plugins() {
    use soundcraft_ui_egui::control::{ControlRequest, drain};
    use std::sync::mpsc;

    common::fixture_dir();
    let folder = tempfile::tempdir().unwrap();
    let mut engine = Engine::default();
    let removed_track = engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Deleted"));
    let kept_track = engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kept"));
    let plugin = "clap:org.soundcraft.test.gain";
    engine.session_mut().track_mut(removed_track).unwrap().mixer.inserts[0] = Some(Insert::new(plugin));
    for slot in 0..3 {
        engine.session_mut().track_mut(kept_track).unwrap().mixer.inserts[slot] = Some(Insert::new(plugin));
    }
    let player = Player::new(engine.session_arc());
    let captured = player.capture_states();
    assert_eq!(captured.len(), 4, "the live player must still hold all four hosted inserts");
    let valid = captured.iter().find(|(track, slot, _)| (*track, *slot) == (kept_track, 2)).unwrap().2.clone();
    assert!(!valid.is_empty());
    let (tx, rx) = mpsc::channel();
    let mut app = SoundApp::new(engine, Some(player), Services::default()).with_control(rx);
    let enqueue = |id: &str, params: Value| {
        let (request, reply) = ControlRequest::new("engine.execute", json!({"command": id, "params": params}));
        tx.send(request).unwrap();
        reply
    };
    let deletion = enqueue("track.delete", json!({"tracks": [removed_track.0]}));
    let removal = enqueue("mix.insert_remove", json!({"track": kept_track.0, "slot": 0}));
    let replacement = enqueue("mix.insert", json!({"track": kept_track.0, "slot": 1, "plugin": "gain"}));
    let copy = folder.path().join("Copy.scraft");

    let before_copy = enqueue("session.inspect", json!({"detail": "full"}));
    let copied = enqueue("session.save_copy", json!({"path": copy}));
    let after_copy = enqueue("session.inspect", json!({"detail": "full"}));
    // One drain, without reconciling playback between any requests.
    drain(&mut app, &egui::Context::default());
    for reply in [deletion, removal, replacement, copied] {
        let reply = reply.try_recv().unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
    }
    assert_eq!(before_copy.try_recv().unwrap(), after_copy.try_recv().unwrap(), "Copy must not modify the open session");

    let mut opened = Engine::default();
    soundcraft_engine::io::open_session(&mut opened, &copy).unwrap();
    assert!(opened.session().track(removed_track).is_none());
    let slots = &opened.session().track(kept_track).unwrap().mixer.inserts;
    assert!(slots[0].is_none());
    assert_eq!(slots[1].as_ref().unwrap().plugin, "gain");
    assert!(slots[1].as_ref().unwrap().state_bytes().is_none());
    assert_eq!(slots[2].as_ref().unwrap().state_bytes(), Some(valid));
    assert!(app.engine.session().track(kept_track).unwrap().mixer.inserts[2].as_ref().unwrap().state_bytes().is_none());
}
