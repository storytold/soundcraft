//! Commit and Bounce render a track with what its plugins are set to now.

use craft_audio::AudioBuffer;
use serde_json::json;
use soundcraft_model::{ChannelFormat, Clip, FileFormat, TrackKind, b64};
use soundcraft_ui_egui::{Services, SoundApp};

/// The plugin plays at one gain while the session still holds an older one, as after a change in
/// the plugin's own window.
#[test]
fn commit_and_bounce_use_the_plugins_current_settings() {
    crate::track_preset_state::install_clap_fixture();
    for command in ["track.commit", "track.bounce"] {
        let mut e = soundcraft_engine::Engine::default();
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
        let tone = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 9_600]] };
        let src = soundcraft_engine::io::add_source(s, "Vox", tone, None, FileFormat::Wav);
        let id = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "Vox", src, 0, 0, 9_600));
        e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
        // (the plugin's gain, then its mode)
        let settings = |gain: f64| b64::encode(&[gain, 0.0].into_iter().flat_map(f64::to_le_bytes).collect::<Vec<u8>>());
        e.execute("mix.insert_state", &json!({"track": t.0, "slot": 0, "state": settings(2.0)})).unwrap();
        // (a parameter kept in the session itself would win over them)
        e.session_mut().track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().params.clear();
        let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
        e.session_mut().track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().state = Some(settings(0.5));
        let mut app = SoundApp::new(e, Some(player), Services::default());

        app.run(command, json!({"tracks": [t.0]})).unwrap();
        let s = app.engine.session();
        let made = s.pool.get(s.sources.last().unwrap().id).unwrap();
        let level = made.buffer.channels[0][4_800];
        assert!((level - 0.5).abs() < 0.01, "{command}: {level}");
    }
}
