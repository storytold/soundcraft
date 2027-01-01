//! The status line says when a paste, move or copy left automation out.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Clip, SourceId, TrackKind};
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn a_paste_move_or_copy_that_leaves_automation_out_says_so() {
    crate::track_preset_state::install_clap_fixture();
    let mut engine = Engine::default();
    let s = engine.session_mut();
    let [from, to] = [0; 2].map(|_| s.add_track(TrackKind::Audio, ChannelFormat::Mono, None));
    let clip = s.new_clip_id();
    s.track_mut(from).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "dc", SourceId(77), 0, 0, 1000));
    let mut app = SoundApp::new(engine, None, Services::default());
    app.run("options.automation_follows_edit", json!({"value": true})).unwrap();
    // The fixture doesn't automate its parameter 3.
    app.run("mix.insert", json!({"track": to.0, "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    app.run("automation.set_point", json!({"track": from.0, "param": "plugin:a:3", "at": 500, "value": 1.0})).unwrap();
    app.run("edit.copy", json!({"tracks": [from.0], "start": 0, "end": 1000})).unwrap();

    let announcements = app.ui.announcements;
    app.run("edit.paste", json!({"tracks": [from.0], "at": 5000})).unwrap();
    assert_eq!(app.ui.announcements, announcements, "a paste that left nothing out says nothing");

    let left = "1 automation lane left out: its parameter can't be automated on that plugin";
    app.run("edit.paste", json!({"tracks": [to.0], "at": 2000})).unwrap();
    assert_eq!((app.ui.status.as_str(), app.ui.announcement.as_str()), (left, left));
    assert_eq!(app.ui.announcements, announcements + 1);

    app.run("edit.move_clips", json!({"clips": [clip.0], "track": to.0, "by": 0, "copy": true})).unwrap();
    assert_eq!(app.ui.announcement, format!("Copied 1 clip; {left}"));

    app.run("edit.move_clips_down", json!({"clips": [clip.0]})).unwrap();
    assert_eq!(app.ui.announcement, format!("Moved 1 clip; {left}"));
}
