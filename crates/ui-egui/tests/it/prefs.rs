//! What the preferences change, tried through the app's own commands.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_ui_egui::{Services, SoundApp};

fn app(prefs: &[(&str, f64)]) -> SoundApp {
    let mut app = SoundApp::new(Engine::default(), None, Services::default());
    app.run("session.new", json!({"name": "Prefs", "replace": true})).unwrap();
    for (name, value) in prefs {
        assert_eq!(app.run("ui.preference", json!({"name": name, "value": value})).unwrap()["value"], *value, "{name}");
    }
    app
}

fn track(app: &mut SoundApp, kind: &str) -> soundcraft_model::Track {
    app.run("track.new", json!({"kind": kind})).unwrap();
    app.engine.session().tracks.last().unwrap().clone()
}

#[test]
fn new_tracks_follow_the_preferences() {
    let mut app = app(&[("tick_tracks", 1.0), ("track_colors", 2.0), ("default_eq", 2.0), ("default_eq_slot", 3.0), ("elastic_method", 1.0)]);
    let t = track(&mut app, "audio");
    assert!(t.ticks_timebase);
    assert_eq!(t.color, [128, 128, 128]);
    assert_eq!(t.mixer.inserts[3].as_ref().map(|i| i.plugin.as_str()), Some("eq_7band"));
    assert_eq!(t.elastic.as_deref(), Some("rhythmic"));
    assert!(track(&mut app, "vca").mixer.inserts.iter().all(Option::is_none));
    let mut plain = self::app(&[]);
    let t = track(&mut plain, "audio");
    assert!(!t.ticks_timebase && t.elastic.is_none() && t.mixer.inserts.iter().all(Option::is_none));
}

#[test]
fn one_track_at_a_time_records_and_loses_its_input_monitoring_when_disarmed() {
    let mut app = app(&[("arm_buttons", 1.0), ("disarm_input", 1.0)]);
    let (a, b) = (track(&mut app, "audio").id, track(&mut app, "audio").id);
    app.run("mix.input_monitor", json!({"tracks": [b.0], "value": true})).unwrap();
    for t in [a, b] {
        app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    }
    let armed = |app: &SoundApp| [a, b].map(|t| app.engine.session().track(t).unwrap().mixer.record_arm);
    assert_eq!(armed(&app), [false, true]);
    app.run("mix.record_arm", json!({"tracks": [b.0], "value": false})).unwrap();
    assert!(!app.engine.session().track(b).unwrap().mixer.input_monitor);
}

#[test]
fn a_new_playlist_goes_on_top_and_the_one_before_keeps_its_clips() {
    let mut app = app(&[("playlists_at", 1.0)]);
    let id = track(&mut app, "audio").id;
    let first = app.engine.session().track(id).unwrap().playlists[0].name.clone();
    app.run("track.playlist_new", json!({"track": id.0})).unwrap();
    let t = app.engine.session().track(id).unwrap();
    assert_eq!((t.active_playlist, t.playlists.len(), t.playlists[1].name.as_str()), (0, 2, first.as_str()));
}

#[test]
fn a_new_session_gets_a_click_track_and_markers_their_own_colours() {
    let mut app = app(&[("click_in_new_sessions", 1.0), ("marker_random_colors", 1.0)]);
    app.run("session.new", json!({"name": "Clic", "replace": true})).unwrap();
    assert!(app.engine.session().tracks.iter().any(|t| t.name == "Click") && app.engine.session().edit.click);
    app.run("markers.add", json!({"at": 0})).unwrap();
    assert!(app.engine.session().markers[0].color.is_some());
}

#[test]
fn a_cut_gets_the_automatic_fades() {
    let mut app = app(&[("auto_fade_ms", 5.0)]);
    app.run("session.new", json!({"name": "Demo", "template": "demo", "replace": true})).unwrap();
    let clip = app.engine.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.is_audio() && c.length > 10_000).unwrap().clone();
    let id = app.engine.session().find_clip(clip.id).unwrap().0;
    let at = clip.start + clip.length / 2;
    app.run("edit.separate", json!({"tracks": [id.0], "at": at})).unwrap();
    let len = app.engine.session().sample_rate.samples(0.005);
    let clips = app.engine.session().track(id).unwrap().clips().to_vec();
    assert!(clips.iter().any(|c| c.start == at && c.fade_in.len == len) && clips.iter().any(|c| c.end() == at && c.fade_out.len == len));
}

#[test]
fn the_step_and_the_gain_nudge_are_those_chosen() {
    let mut app = app(&[("step_seconds", 2.5), ("gain_nudge_db", 0.5)]);
    app.run("transport.fast_forward", json!({})).unwrap();
    app.logic(&egui::Context::default());
    assert_eq!(app.engine.session().edit.selection.start, app.engine.session().sample_rate.samples(2.5));
}

#[test]
fn backups_are_kept_beside_the_session_up_to_the_number_chosen() {
    let folder = std::env::temp_dir().join(format!("orion-backups-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let mut app = app(&[("backups_kept", 2.0)]);
    let path = folder.join("Chanson.scraft");
    app.run("session.save_as", json!({"path": path.to_str().unwrap()})).unwrap();
    for _ in 0..4 {
        soundcraft_ui_egui::pref_hooks::write_backup_for_test(&app);
    }
    let mut names: Vec<_> =
        std::fs::read_dir(&folder).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).filter(|n| n.contains("backup")).collect();
    names.sort();
    assert_eq!(names, ["Chanson.backup-003.scraft", "Chanson.backup-004.scraft"]);
    app.run("session.open", json!({"path": folder.join("Chanson.backup-004.scraft").to_str().unwrap(), "replace": true})).unwrap();
    std::fs::remove_dir_all(folder).unwrap();
}
