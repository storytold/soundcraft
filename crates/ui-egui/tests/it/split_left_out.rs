//! The status line says when Split into Mono leaves plug-ins behind.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, TrackKind};
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn a_split_that_leaves_a_plugin_out_says_so() {
    let mut engine = Engine::default();
    let track = engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let mut app = SoundApp::new(engine, None, Services::default());
    let announcements = app.ui.announcements;
    app.run("track.split_into_mono", json!({"tracks": [track.0]})).unwrap();
    assert_eq!(app.ui.announcements, announcements, "nothing was left out");
    app.run("mix.insert", json!({"track": track.0, "plugin": "gain"})).unwrap();
    app.run("track.split_into_mono", json!({"tracks": [track.0]})).unwrap();
    assert_eq!(app.ui.announcement, "Split into mono tracks without its plug-in, which stays on the original track");
}
