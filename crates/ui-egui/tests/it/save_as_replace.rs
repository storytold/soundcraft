//! Save As and the exports ask before they write over a file, and Enter alone never replaces it.
use egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, dialogs::Dialog};

#[test]
fn saving_over_another_session_takes_the_replace_button() {
    let dir = std::env::temp_dir().join(format!("soundcraft-ui-replace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Song.scraft");
    soundcraft_engine::Engine::default().execute("session.save_as", &json!({"path": path})).unwrap();
    let other = std::fs::read(&path).unwrap();
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.dialogs.open = Some(Dialog::PathPrompt {
        cmd: "session.save_as".into(),
        title: "Save Session As".into(),
        path: path.to_string_lossy().into(),
        key: "path".into(),
    });
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(std::fs::read(&path).unwrap(), other);
    h.get_by_label("Replace").click();
    h.run_steps(3);
    // The demo session has enough audio to be saved in the background.
    while h.state().saves.busy() {
        assert_eq!(std::fs::read(&path).unwrap(), other, "not replaced before all the audio is written");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.step();
    }
    assert_ne!(std::fs::read(&path).unwrap(), other);
    assert_eq!(h.state().engine.path, Some(path.to_string_lossy().into_owned()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file that an export would write over is named, and stays until Replace is clicked.
#[test]
fn exporting_over_a_file_takes_the_replace_button() {
    let dir = std::env::temp_dir().join(format!("soundcraft-ui-export-replace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut engine = soundcraft_engine::demo::demo_engine();
    let clip = engine.session().track_by_name("Kick").unwrap().clips()[0].id;
    engine.execute("edit.select", &json!({"tracks": ["Kick"], "clips": [clip.0]})).unwrap();
    let app = SoundApp::new(engine, None, Services::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    // A clip group file gets its extension when the name has none; the others are named as typed.
    for (cmd, written) in [
        ("file.export_midi", "Take"),
        ("file.export_session_text", "Take"),
        ("file.export_sibelius", "Take"),
        ("file.print_score", "Take"),
        ("file.export_clip_groups", "Take.scgrp"),
        ("track.save_preset", "Take"),
        ("file.export_selected_tracks_as_session", "Take.scraft"),
    ] {
        for (typed, written) in [("Take", written), ("Take.out", "Take.out")] {
            let file = dir.join(written);
            std::fs::write(&file, "keep me").unwrap();
            let prompt = |path: &std::path::Path| Dialog::PathPrompt {
                cmd: cmd.into(),
                title: "Export".into(),
                path: path.to_string_lossy().into(),
                key: "path".into(),
            };
            h.state_mut().dialogs.open = Some(prompt(&dir));
            h.run_steps(3);
            assert!(h.query_by_label("Replace").is_none(), "{cmd}: a folder on the way to a file is not one to replace");
            h.state_mut().dialogs.open = Some(prompt(&dir.join(typed)));
            h.run_steps(3);
            h.key_press(egui::Key::Enter);
            h.run_steps(3);
            assert_eq!(std::fs::read(&file).unwrap(), b"keep me", "{cmd} to {typed}");
            h.get_by_label(&format!("“{written}” already exists. Do you want to replace it?"));
            h.get_by_label("Replace").click();
            h.run_steps(3);
            assert_ne!(std::fs::read(&file).unwrap(), b"keep me", "{cmd} to {typed}: {}", h.state().ui.status);
            std::fs::remove_file(&file).unwrap();
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
