use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, menus};

#[test]
fn undo_and_redo_name_the_step_they_would_take() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let label = |app: &SoundApp, id| menus::live_label(app, Some(id));
    assert_eq!(label(&app, "edit.undo").as_deref(), Some("Can't Undo"));
    app.run("mix.mute", json!({"track": "Kick"})).unwrap();
    assert_eq!(label(&app, "edit.undo").as_deref(), Some("Undo Mute"));
    assert_eq!(label(&app, "edit.redo").as_deref(), Some("Can't Redo"));
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(label(&app, "edit.redo").as_deref(), Some("Redo Mute"));
    assert_eq!(label(&app, "edit.copy"), None);
}

#[test]
fn heal_reports_skipped_seams_in_the_status_and_live_region() {
    use craft_audio::AudioBuffer;
    use egui::accesskit::{Live, Role};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use soundcraft_engine::{Engine, edit, io};
    use soundcraft_model::{ChannelFormat, Clip, FileFormat, Session, TrackKind};

    for splits in [&[10][..], &[10, 20][..]] {
        let mut session = Session::default();
        let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let audio = AudioBuffer { sample_rate: session.sample_rate.hz(), channels: vec![vec![0.0; 30]] };
        let source = io::add_source(&mut session, "Synthetic audio", audio, None, FileFormat::Wav);
        let id = session.new_clip_id();
        let playlist = session.track_mut(track).unwrap().playlist_mut().unwrap();
        playlist.clips.push(Clip::audio(id, "Clip", source, 0, 0, 30));
        for &at in splits {
            assert_eq!(edit::separate_at(&mut session, track, at), 1);
        }
        let playlist = session.track_mut(track).unwrap().playlist_mut().unwrap();
        playlist.clips.last_mut().unwrap().edit_locked = true;
        let mut app = SoundApp::new(Engine::new(session), None, Services::default());
        let previous_announcements = app.ui.announcements;
        let result = app.run("edit.heal", json!({"track": track, "start": 0, "end": 30})).unwrap();
        let healed = splits.len() - 1;
        assert_eq!(result["healed"], healed);
        assert_eq!(result["skipped"].as_array().unwrap()[0]["reason"], "locked");
        assert!(app.ui.status.contains(&format!("Healed: {healed}. Skipped: 1.")), "{}", app.ui.status);
        assert_eq!(app.ui.announcements, previous_announcements + 1);
        let status = app.ui.status.clone();
        let mut h = Harness::builder()
            .with_context_setup(soundcraft_ui_egui::framework::install_headless)
            .with_size(egui::vec2(1400.0, 900.0))
            .build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(&ui.ctx().clone());
                    app.ui(ui);
                },
                app,
            );
        h.run_steps(4);
        assert!(h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains(&status))));
        assert!(
            h.query_all_by_role(Role::Status)
                .any(|n| { n.accesskit_node().label().as_deref() == Some(status.as_str()) && n.accesskit_node().live() == Live::Polite })
        );
    }
}
