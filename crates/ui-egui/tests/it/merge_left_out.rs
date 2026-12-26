//! The status line says what Merge into Stereo could not take over.

use serde_json::json;
use soundcraft_model::{ChannelFormat, TrackKind};
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn merging_into_stereo_says_what_did_not_come_along() {
    for (volume, plugin) in [(-6.0, true), (-6.0, false), (0.0, true), (0.0, false)] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let s = app.engine.session_mut();
        let from = s.tracks.iter().find(|t| t.kind == TrackKind::Audio && t.format == ChannelFormat::Mono && !t.clips().is_empty()).unwrap().clone();
        let tracks = ["A", "B"].map(|name| {
            let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
            let clips = from.clips().to_vec();
            s.track_mut(id).unwrap().playlist_mut().unwrap().clips = clips;
            id.0
        });
        app.run("mix.volume", json!({"tracks": [tracks[0]], "db": volume})).unwrap();
        if plugin {
            app.run("mix.insert", json!({"track": tracks[1], "plugin": "gain"})).unwrap();
        }
        app.ui.status.clear();
        app.run("track.merge_to_stereo", json!({"tracks": tracks})).unwrap();
        let status = &app.ui.status;
        assert_eq!((status.contains("level"), status.contains("plug-ins")), (volume != 0.0, plugin), "{status}");
        assert_eq!(status.is_empty(), volume == 0.0 && !plugin, "{status}");
    }
}
