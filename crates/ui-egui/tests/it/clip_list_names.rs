//! The clip list tells clips of one name apart: each row of a repeated name reads differently, starts with the clip's
//! name, and is a list option a screen reader can name and see selected.

use egui::accesskit::{Role, Toggled};
use egui::{Key, vec2};
use egui_kittest::{Harness, kittest::NodeT, kittest::Queryable};
use serde_json::json;
use soundcraft_model::{ChannelFormat, Clip, FileFormat, Session, TrackKind};
use soundcraft_ui_egui::{Services, SoundApp, panels};

#[test]
fn clip_rows_of_one_name_read_differently_and_name_themselves() {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    // Two more clips of the first file: three clips now share its name.
    let (source, name) = {
        let s = h.state().engine.session();
        (s.sources[0].id.0, s.sources[0].name.clone())
    };
    for _ in 0..2 {
        h.state_mut().run("clip.place_source", json!({"source": source})).unwrap();
    }
    h.run_steps(5);
    let rows: Vec<String> = h
        .query_all_by_role(Role::ListBoxOption)
        .filter_map(|n| n.accesskit_node().label())
        .filter(|label| label.starts_with(&name) && !label.ends_with("ch)"))
        .collect();
    assert!(rows.len() >= 3, "the clip list shows each clip of {name}: {rows:?}");
    let distinct: std::collections::HashSet<&String> = rows.iter().collect();
    assert_eq!(distinct.len(), rows.len(), "no two clip rows of {name} read the same: {rows:?}");

    let first = rows[0].clone();
    h.get_by_role_and_label(Role::ListBoxOption, &first).click();
    h.run_steps(3);
    assert_eq!(h.get_by_role_and_label(Role::ListBoxOption, &first).accesskit_node().is_selected(), Some(true), "a clicked row reads as selected");

    // The rows sit in one list a screen reader names.
    h.get_by_role_and_label(Role::ListBox, "Clips");
    let row = h.get_by_role_and_label(Role::ListBoxOption, &first);
    let mut parent = row.accesskit_node().parent();
    while let Some(p) = parent.filter(|p| p.role() != Role::ListBox) {
        parent = p.parent();
    }
    assert_eq!(parent.and_then(|p| p.label()).as_deref(), Some("Clips"), "a clip row is an option of the Clips list");
}

const CLIPS: &str = "Clips: show the clips on tracks in the Clip List";

/// The (files, clips) rows on screen.
fn rows(h: &Harness<'_, SoundApp>) -> (Vec<String>, Vec<String>) {
    let labels = h.query_all_by_role(Role::ListBoxOption).filter_map(|n| n.accesskit_node().label());
    labels.partition(|label| label.ends_with("ch)"))
}

/// The standalone panel paints its header in the app's bold font before it draws the rows.
fn list_harness(s: Session) -> Harness<'static, SoundApp> {
    let app = SoundApp::new(soundcraft_engine::Engine::new(s), None, Services::default());
    panel_harness(app)
}

fn panel_harness(app: SoundApp) -> Harness<'static, SoundApp> {
    let mut h = Harness::builder()
        .with_context_setup(|ctx| {
            soundcraft_ui_egui::framework::install_headless(ctx);
            soundcraft_ui_egui::fonts::install(ctx, false);
        })
        .with_size(vec2(300.0, 400.0))
        .build_ui_state(|ui, app: &mut SoundApp| panels::clip_list(app, ui), app);
    h.run_steps(3);
    h
}

#[test]
fn the_subset_name_is_searchable_and_selects_only_the_trimmed_clip() {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 100]] };
    let source = soundcraft_engine::io::add_source(&mut s, "Take", audio, None, FileFormat::Wav);
    let whole = Clip::audio(s.new_clip_id(), "Take", source, 0, 0, 100);
    let part = Clip::audio(s.new_clip_id(), "Take", source, 25, 100, 75);
    let id = part.id;
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.extend([whole, part]);
    let mut h = list_harness(s);
    let (files, clips) = rows(&h);
    assert_eq!(files.len(), 1);
    assert!(!files[0].contains("subset"));
    assert_eq!(clips, ["Take (1)", "Take (subset) (2)"]);
    h.get_by_role_and_label(Role::TextInput, "Find clips").focus();
    h.run_steps(1);
    h.event(egui::Event::Text("subset".into()));
    h.run_steps(2);
    assert_eq!(rows(&h), (vec![], vec![clips[1].clone()]));
    h.get_by_role_and_label(Role::ListBoxOption, &clips[1]).click();
    h.run_steps(3);
    assert_eq!(h.state().engine.session().edit.selected_clips, vec![id]);
    assert_eq!(h.state().engine.session().tracks[0].clips()[1].name, "Take");
}

#[test]
fn the_files_and_clips_switches_narrow_the_list_and_nothing_else() {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    for (i, name) in ["Kick", "Snare"].into_iter().enumerate() {
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 100]] };
        let id = soundcraft_engine::io::add_source(&mut s, &format!("{name} take"), audio, None, FileFormat::Wav);
        let clip = Clip::audio(s.new_clip_id(), name, id, 0, i as i64 * 100, 100);
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    }
    let mut h = list_harness(s);
    assert_eq!((rows(&h).0.len(), rows(&h).1.len()), (2, 2), "both kinds show at first");
    let clip = h.state().engine.session().tracks[0].clips()[0].id.0;
    h.state_mut().run("edit.select", json!({"clips": [clip]})).unwrap();

    let press = |h: &mut Harness<'_, SoundApp>, label: &str| {
        h.get_by_role_and_label(Role::Button, label).focus();
        h.run_steps(1);
        h.key_press(Key::Enter);
        h.run_steps(2);
    };
    press(&mut h, CLIPS);
    assert_eq!(h.get_by_role_and_label(Role::Button, CLIPS).accesskit_node().toggled(), Some(Toggled::False));
    assert_eq!((rows(&h).0.len(), rows(&h).1.len()), (2, 0), "only files");
    assert_eq!(h.state().engine.session().edit.selected_clips.len(), 1, "a hidden clip stays selected");

    for wrong in [json!("false"), json!(0), json!(null)] {
        assert!(h.state_mut().run("view.clip_list_files", json!({"value": wrong})).is_err(), "a value that is not true or false is refused");
    }
    assert!(h.state().ui.clip_list_files, "a refused value leaves the switch as it was");
    h.state_mut().run("view.clip_list_clips", json!({"value": true})).unwrap();
    h.state_mut().run("view.clip_list_files", json!({"value": false})).unwrap();
    h.run_steps(2);
    assert_eq!((rows(&h).0.len(), rows(&h).1.len()), (0, 2), "only clips");
    h.get_by_role_and_label(Role::TextInput, "Find clips").focus();
    h.run_steps(1);
    h.event(egui::Event::Text("kick".into()));
    h.run_steps(2);
    assert_eq!(rows(&h), (vec![], vec!["Kick".to_owned()]), "the search still narrows what is left");

    press(&mut h, CLIPS);
    assert_eq!(rows(&h), (vec![], vec![]));
    h.get_by_label("Nothing to show with this search and these switches.");
}

#[test]
fn whole_recordings_stay_whole_when_session_import_rounds_their_ends() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Donor.scraft").to_string_lossy().into_owned();
    let mut donor = soundcraft_engine::Engine::default();
    donor.execute("session.new", &json!({"sample_rate": 44_100})).unwrap();
    let s = donor.session_mut();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let audio = craft_audio::AudioBuffer { sample_rate: 44_100, channels: vec![vec![0.25; 1_001]] };
    let source = soundcraft_engine::io::add_source(s, "Take", audio, None, FileFormat::Wav);
    // At 48 kHz these whole clips fall short of the scaled file by one, one and two samples.
    for (index, stretch) in [(1, 1), (2, 2), (4, 4)] {
        let mut clip = Clip::audio(s.new_clip_id(), format!("Take {index}"), source, 0, index * 2_237, 1_001 * stretch);
        clip.stretch = stretch as f64;
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    }
    soundcraft_engine::io::save_session(&mut donor, &path).unwrap();
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("session.new", json!({"sample_rate": 48_000})).unwrap();
    app.run("file.import_session_data", json!({"path": path})).unwrap();
    let h = panel_harness(app);
    let (_, mut clips) = rows(&h);
    clips.sort();
    assert_eq!(clips, ["Take 1", "Take 2", "Take 4"]);
}

#[test]
fn a_fractional_stretch_rounded_before_import_stays_whole_but_a_shorter_piece_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Donor.scraft").to_string_lossy().into_owned();
    let mut donor = soundcraft_engine::Engine::default();
    donor.execute("session.new", &json!({"sample_rate": 44_100})).unwrap();
    let s = donor.session_mut();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let audio = craft_audio::AudioBuffer { sample_rate: 44_100, channels: vec![vec![0.25; 1_004]] };
    let source = soundcraft_engine::io::add_source(s, "Take", audio, None, FileFormat::Wav);
    // round(1004 * 0.6) = 602. At 192 kHz this spans 2620 samples, three short of round(4371 * 0.6).
    for (name, start, length) in [("Full", 10, 602), ("Cut", 1_000, 601)] {
        let mut clip = Clip::audio(s.new_clip_id(), name, source, 0, start, length);
        clip.stretch = 0.6;
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    }
    soundcraft_engine::io::save_session(&mut donor, &path).unwrap();
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("session.new", json!({"sample_rate": 192_000})).unwrap();
    app.run("file.import_session_data", json!({"path": path})).unwrap();
    let saved = dir.path().join("Imported.scraft").to_string_lossy().into_owned();
    soundcraft_engine::io::save_session(&mut app.engine, &saved).unwrap();
    app.run("session.open", json!({"path": saved})).unwrap();
    let full = app.engine.session().tracks.iter().flat_map(|tr| tr.clips()).find(|c| c.name == "Full").unwrap();
    assert_eq!(full.length, 2_620);
    assert_eq!(app.engine.session().source(full.source().unwrap()).unwrap().frames, 4_371);
    let mut h = panel_harness(app);
    let (_, mut clips) = rows(&h);
    clips.sort();
    assert_eq!(clips, ["Cut (subset)", "Full"]);

    // The exception covers exactly the imported length. Even a one-sample end trim changes the row.
    let s = h.state_mut().engine.session_mut();
    let track = s.tracks.iter().find(|t| t.clips().iter().any(|c| c.name == "Full")).unwrap().id;
    let clip = s.track_mut(track).unwrap().playlist_mut().unwrap().clips.iter_mut().find(|c| c.name == "Full").unwrap();
    clip.length -= 1;
    h.run_steps(3);
    assert!(rows(&h).1.contains(&"Full (subset)".to_owned()));
}
