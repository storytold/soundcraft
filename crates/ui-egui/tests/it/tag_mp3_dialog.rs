//! File › Tag MP3...: the form reaches the file, and one the command refuses keeps what was typed.
use craft_audio::id3::Tag;
use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp, menus};

#[test]
fn the_form_tags_the_file_and_stays_open_when_it_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (mp3, wav) = (dir.path().join("episode.mp3"), dir.path().join("episode.wav"));
    std::fs::write(&mp3, b"\xff\xfb\x90\x00audio").unwrap();
    std::fs::write(&wav, b"RIFF\x24\0\0\0WAVEfmt ").unwrap();
    let mut e = soundcraft_engine::Engine::default();
    let rate = e.session().sample_rate.samples(1.0);
    for (name, at) in [("Intro", 10), ("Topic", 14)] {
        e.execute("markers.add", &json!({"name": name, "at": at * rate})).unwrap();
    }
    e.execute("edit.select", &json!({"start": 10 * rate, "end": 20 * rate})).unwrap();
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1400.0, 900.0))
        .with_max_steps(1_000)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            SoundApp::new(e, None, Services::default()),
        );
    h.run_steps(5);
    let path = "File > Tag MP3...";
    let id = menus::command_for_path(path, &menus::ui_aliases()).unwrap();
    menus::invoke_menu(h.state_mut(), &id, path);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Button, "Tag").accesskit_node().is_disabled(), "no file yet");

    let title = h.get_by_role_and_label(Role::TextInput, "Title").rect();
    assert!(title.width() > 200.0, "room to read a title: {title:?}");
    // The keyboard starts in the file field, and Tab goes on to the title.
    h.event(egui::Event::Text(wav.to_string_lossy().into_owned()));
    h.run_steps(2);
    h.key_press(Key::Tab);
    h.run_steps(2);
    h.event(egui::Event::Text("Episode 1".into()));
    h.run_steps(2);
    for label in ["Chapters from the session's markers", "The file starts at the edit selection"] {
        h.get_by_label(label).click();
        h.run_steps(2);
    }
    h.get_by_role_and_label(Role::TextInput, "Title").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(5);
    let ui = &h.state().ui;
    assert!(ui.status.contains("not an MP3"), "{}", ui.status);
    let Some(Dialog::TagMp3(form)) = &mut h.state_mut().dialogs.open else { panic!("a refused form stays open") };
    assert_eq!(form.title, "Episode 1");

    form.path = mp3.to_string_lossy().into_owned();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(5);
    assert!(h.state().dialogs.open.is_none(), "{}", h.state().ui.status);
    assert_eq!(h.state().ui.announcement, h.state().ui.status, "the outcome is announced");
    let bytes = std::fs::read(&mp3).unwrap();
    assert_eq!(Tag::read(&bytes).unwrap().unwrap().0.text(b"TIT2").as_deref(), Some("Episode 1"));
    let starts: Vec<_> = craft_audio::tags::read(&bytes).markers.into_iter().map(|m| (m.name, m.start)).collect();
    assert_eq!(starts, [("Intro".to_string(), 0.0), ("Topic".to_string(), 4000.0)], "counted from the selection");
}
