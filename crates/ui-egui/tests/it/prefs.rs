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

#[test]
fn a_track_records_with_a_fader_of_its_own_when_they_are_not_linked() {
    for linked in [true, false] {
        let mut app = app(&[("link_record_faders", f64::from(u8::from(linked)))]);
        let id = track(&mut app, "audio").id;
        let level = |app: &SoundApp| app.engine.session().track(id).unwrap().mixer.volume_db;
        let arm = |app: &mut SoundApp, on: bool| app.run("mix.record_arm", json!({"tracks": [id.0], "value": on})).unwrap();
        app.run("mix.volume", json!({"track": id.0, "db": -10.0})).unwrap();
        arm(&mut app, true);
        app.run("mix.volume", json!({"track": id.0, "db": -3.0})).unwrap();
        arm(&mut app, false);
        assert_eq!(level(&app), if linked { -3.0 } else { -10.0 });
        arm(&mut app, true);
        assert_eq!(level(&app), -3.0);
    }
}

#[test]
fn a_new_session_folds_down_as_the_preferences_say() {
    let mut app = app(&[("fold_surround", -6.0), ("fold_center", -4.5), ("fold_lfe", 1.0), ("fold_matrix", 1.0)]);
    app.run("session.new", json!({"name": "Film", "replace": true})).unwrap();
    let now = app.run("setup.downmix", json!({})).unwrap();
    let said = now.to_string();
    assert!(said.contains("-6.0") && said.contains("-4.5"), "{said}");
}

#[test]
fn a_processed_clip_can_be_drawn_out_over_its_handles() {
    let handles = |choice: f64| {
        let mut app = app(&[("handles", choice), ("handle_seconds", 0.5)]);
        let rate = app.engine.session().sample_rate.samples(1.0);
        let id = track(&mut app, "audio").id;
        let sound: Vec<f32> = (0..rate * 4).map(|i| (i as f32 * 0.05).sin() * i as f32 / (rate * 4) as f32).collect();
        let s = app.engine.session_mut();
        let source = soundcraft_model::SourceId(77);
        let buffer = craft_audio::AudioBuffer { sample_rate: rate as u32, channels: vec![sound.clone()] };
        s.pool.insert(source, std::sync::Arc::new(soundcraft_model::SourceAudio::new(buffer)));
        let clip = 9_001;
        s.track_mut(id).unwrap().playlists[0].clips.push(soundcraft_model::Clip::audio(
            soundcraft_model::ClipId(clip),
            "Take",
            source,
            rate,
            rate * 2,
            rate,
        ));
        if choice > 1.0 {
            // The louder sound after the clip doesn't count for its peak.
            app.run("audiosuite.process", json!({"process": "normalize", "params": {"target_db": 0.0}, "clips": [clip]})).unwrap();
            let c = &app.engine.session().track(id).unwrap().playlists[0].clips[0];
            let soundcraft_model::ClipContent::Audio { source, offset } = c.content else { panic!() };
            let made = app.engine.session().pool.get(source).unwrap();
            let own = &made.channel(0).unwrap()[offset as usize..(offset + rate) as usize];
            assert!((own.iter().fold(0.0f32, |p, v| p.max(v.abs())) - 1.0).abs() < 1e-3);
            app.run("edit.undo", json!({})).unwrap();
        }
        app.run("audiosuite.process", json!({"process": "invert", "clips": [clip]})).unwrap();
        let s = app.engine.session();
        let c = &s.track(id).unwrap().playlists[0].clips[0];
        let soundcraft_model::ClipContent::Audio { source, offset } = c.content else { panic!() };
        assert_eq!((c.start, c.length), (rate * 2, rate), "the clip stays where it was");
        let made = s.pool.get(source).unwrap();
        let data = made.channel(0).unwrap();
        // What is heard is the clip's own sound, turned over, and so are its handles.
        for at in [0, offset / 2, offset, offset + rate / 2, data.len() as i64 - 1] {
            let was = sound[(rate - offset + at) as usize];
            assert!((data[at as usize] + was).abs() < 1e-3, "{at}: {} {was}", data[at as usize]);
        }
        (offset, data.len() as i64 - offset - rate, rate)
    };
    assert_eq!(handles(0.0), (0, 0, handles(0.0).2));
    let (before, after, rate) = handles(1.0);
    assert_eq!((before, after), (rate / 2, rate / 2));
    let (before, after, rate) = handles(2.0);
    assert_eq!((before, after), (rate, rate * 2));
}
