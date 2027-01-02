//! Track presets, copies, Undo and a new audio device take the hosted plugin's current state, not
//! the one the session last stored.

use serde_json::{Value, json};
use soundcraft_dsp::PluginEditor;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Insert, Session, TrackId, TrackKind, b64};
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
    app_ahead_of_the_session(Player::new)
}

fn app_ahead_of_the_session(player: impl FnOnce(std::sync::Arc<Session>) -> Player) -> (SoundApp, TrackId, Vec<u8>) {
    install_clap_fixture();
    let mut engine = Engine::default();
    let track = engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Vox"));
    engine.session_mut().track_mut(track).unwrap().mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.gain"));
    let player = player(engine.session_arc());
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

/// The app of [`app_with_a_plugin_ahead_of_the_session`] with its song saved, and what gives it another
/// audio device: Reconnect, or the answer of one that was slow to answer (`late`).
fn saved_app_for_a_new_device(late: bool) -> (SoundApp, TrackId, Vec<u8>, impl Fn(&mut SoundApp), tempfile::TempDir) {
    let (answer, answered) = std::sync::mpsc::channel();
    let (mut app, track, live) =
        app_ahead_of_the_session(|session| if late { Player::waiting_for_output(session, answered) } else { Player::new(session) });
    let dir = tempfile::tempdir().unwrap();
    app.engine.execute("session.save_as", &json!({"path": dir.path().join("song.scraft").to_string_lossy()})).unwrap();
    assert!(!app.engine.is_dirty());
    let new_device = move |app: &mut SoundApp| {
        if !late {
            return app.reconnect_audio();
        }
        answer.send(true).unwrap();
        let ctx = egui::Context::default();
        let start = std::time::Instant::now();
        while app.player().unwrap().output_pending() {
            assert!(start.elapsed().as_secs() < 20, "the late device is not taken up");
            ctx.run_ui(egui::RawInput::default(), |ui| app.logic(ui.ctx())).textures_delta.clear();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    (app, track, live, new_device, dir)
}

#[test]
fn a_new_audio_device_is_not_a_change_to_the_song() {
    for late in [false, true] {
        let (mut app, track, live, new_device, dir) = saved_app_for_a_new_device(late);
        new_device(&mut app);
        assert!(!app.engine.is_dirty(), "late: {late}");
        assert_eq!(app.player().unwrap().capture_states(), vec![(track, 0, live.clone())], "late: {late}");
        // The next save has the settings the plugin plays with.
        app.run("session.save", json!({})).unwrap();
        let mut saved = Engine::default();
        saved.execute("session.open", &json!({"path": dir.path().join("song.scraft").to_string_lossy()})).unwrap();
        assert_eq!(saved.session().track(track).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes(), Some(live), "late: {late}");
    }
}

/// Undoing the only change made since the save leaves nothing to save, with a new device in between too.
#[test]
fn a_new_audio_device_keeps_the_saved_song_within_reach_of_undo() {
    for late in [false, true] {
        let (mut app, track, live, new_device, _dir) = saved_app_for_a_new_device(late);
        app.run("track.rename", json!({"track": track.0, "name": "Lead"})).unwrap();
        new_device(&mut app);
        assert!(app.engine.is_dirty(), "the new name is a change, late: {late}");
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(stored(&app, track), Some(live), "late: {late}");
        assert!(!app.engine.is_dirty(), "late: {late}");
    }
}

/// What the plugin says has changed still asks to be saved. (`plugin_reports.rs` has one whose window was opened.)
#[test]
fn a_plugin_that_says_it_changed_still_counts_with_a_new_audio_device() {
    for late in [false, true] {
        let (mut app, track, live, new_device, _dir) = saved_app_for_a_new_device(late);
        app.player().unwrap().set_editor(track, 0, Box::new(ChangedEditor));
        new_device(&mut app);
        assert_eq!(stored(&app, track), Some(live), "late: {late}");
        assert!(app.engine.is_dirty(), "late: {late}");
    }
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

/// An editor that says its plugin's state changed at every poll.
struct ChangedEditor;

impl PluginEditor for ChangedEditor {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        false
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
    fn state_changed(&mut self) -> bool {
        true
    }
}

/// A plugin that gives a state it then refuses doesn't take what the session held: a usable state,
/// or none. That holds too when its editor reports the change just as the device changes.
#[test]
fn a_new_audio_device_keeps_the_stored_state_a_plugin_refuses_the_settings_for() {
    for (has_state, editor) in [(true, false), (false, false), (true, true), (false, true)] {
        let (mut app, track, _) = app_with_a_plugin_ahead_of_the_session();
        if !has_state {
            app.engine.session_mut().track_mut(track).unwrap().mixer.inserts[0].as_mut().unwrap().state = None;
        }
        let before = stored(&app, track);
        assert_eq!(before.is_some(), has_state);
        let player = app.player().unwrap();
        player.set_state_reader(track, 0, Box::new(|| Some(vec![0xff; 16])));
        if editor {
            player.set_editor(track, 0, Box::new(ChangedEditor));
        }
        app.reconnect_audio();
        assert_eq!(stored(&app, track), before, "has_state: {has_state}, editor: {editor}");
    }
}
