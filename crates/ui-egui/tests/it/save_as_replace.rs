//! Save As and the exports ask before they write over a file, and Enter alone never replaces it.
use egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, dialogs::Dialog, menus};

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

/// The menu item asks where to save the text and writes it there. A command without a path still answers with the text.
#[test]
fn session_info_as_text_from_the_menu_asks_where_to_save() {
    let dir = std::env::temp_dir().join(format!("soundcraft-ui-session-info-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let answer = app.run("file.export_session_text", json!({})).unwrap();
    assert!(app.dialogs.open.is_none(), "a command opens no prompt");
    menus::invoke_menu(&mut app, "file.export_session_text", "File > Export > Session Info as Text...");
    let Some(Dialog::PathPrompt { path, .. }) = &mut app.dialogs.open else { panic!("no save prompt: {:?}", app.dialogs.open) };
    let file = dir.join(std::path::Path::new(path.as_str()).file_name().unwrap());
    assert_eq!(file.extension().unwrap(), "txt");
    *path = file.to_string_lossy().into();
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
    assert!(h.state().dialogs.open.is_none(), "{}", h.state().ui.status);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), answer["text"].as_str().unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The path has the keyboard as its prompt opens, and Enter in it saves (no file is there to replace).
#[test]
fn a_path_prompt_takes_the_typing_as_it_opens() {
    let dir = std::env::temp_dir().join(format!("soundcraft-ui-prompt-typing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Song.scraft");
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.dialogs.open =
        Some(Dialog::PathPrompt { cmd: "session.save_as".into(), title: "Save Session As".into(), path: String::new(), key: "path".into() });
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    h.event(egui::Event::Text(path.to_string_lossy().into_owned()));
    h.run_steps(2);
    let field = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "File path");
    assert!(field.is_focused(), "the path has the keyboard");
    assert_eq!(field.value().as_deref(), Some(&*path.to_string_lossy()), "the typing is in the path");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(path.exists(), "Enter in the typed path saves: {:?}", h.state().dialogs.open);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Choosing a row in Save As's File path right-click menu by keyboard (Down + Enter) runs the edit command
/// and leaves Save As open without saving the old path.
#[test]
fn enter_in_the_save_as_fields_menu_runs_select_all_and_keeps_the_prompt_open() {
    use egui::{Event, Key, Modifiers, PointerButton, accesskit::Role};
    let dir = std::env::temp_dir().join(format!("soundcraft-ui-prompt-menu-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let old_path = dir.join("OldSong.scraft");
    let new_path = dir.join("NewSong.scraft");
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.dialogs.open = Some(Dialog::PathPrompt {
        cmd: "session.save_as".into(),
        title: "Save Session As".into(),
        path: old_path.to_string_lossy().into(),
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
    let pos = h.get_by_role_and_label(Role::TextInput, "File path").rect().center();
    h.event(Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
    assert!(h.query_by_role_and_label(Role::MenuItem, "Select All").is_some(), "right-click opens the File path menu");
    for _ in 0..8 {
        if h.get_by_role_and_label(Role::MenuItem, "Select All").is_focused() {
            break;
        }
        h.key_press(Key::ArrowDown);
        h.run_steps(2);
    }
    assert!(h.get_by_role_and_label(Role::MenuItem, "Select All").is_focused(), "Down moves into Save As's field menu");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(h.state().dialogs.open.is_some(), "Enter in the field menu keeps Save As open");
    assert!(!old_path.exists(), "Enter in the field menu must not save the old path");
    assert!(h.query_by_role_and_label(Role::MenuItem, "Select All").is_none(), "the field menu closed");
    h.event(Event::Text(new_path.to_string_lossy().into_owned()));
    h.run_steps(3);
    assert_eq!(
        h.get_by_role_and_label(Role::TextInput, "File path").value().as_deref(),
        Some(&*new_path.to_string_lossy()),
        "Select All selected the old path so typing replaced it"
    );
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(new_path.exists(), "Enter after the menu closes saves the new path");
    let _ = std::fs::remove_dir_all(&dir);
}
