//! Export Clips as Files: the prompt's bit depth reaches the files, and clips cut off at full scale are named.
use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp};

/// The demo session with one clip selected, raised far over full scale.
fn harness() -> Harness<'static, SoundApp> {
    let mut e = soundcraft_engine::demo::demo_engine();
    let id = e.session().tracks.iter().find_map(|t| t.clips().iter().find(|c| c.is_audio()).map(|c| c.id)).unwrap();
    e.execute("clip.gain", &json!({"clips": [id.0], "db": 36.0})).unwrap();
    e.session_mut().edit.selected_clips = vec![id];
    let app = SoundApp::new(e, None, Services::default());
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1400.0, 900.0))
        .with_max_steps(1_000)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    h
}

#[test]
fn the_prompt_says_a_clip_was_cut_off_and_32_bit_float_keeps_it() {
    let tmp = tempfile::tempdir().unwrap();
    let mut h = harness();
    for (float, name) in [(false, "int"), (true, "float")] {
        let dir = tmp.path().join(name);
        let app = h.state_mut();
        assert!(app.dialogs.open_for_command(&app.engine, "file.export_clips"));
        if let Some(Dialog::PathPrompt { path, .. }) = &mut app.dialogs.open {
            *path = dir.to_string_lossy().into_owned();
        }
        h.run_steps(3);
        if float {
            h.get_by_role_and_label(Role::ComboBox, "Bit Depth").focus();
            h.run_steps(2);
            h.key_press(Key::Space);
            h.run_steps(3);
            h.get_by_label("32f-bit").click();
            h.run_steps(3);
        }
        h.get_by_role_and_label(Role::Button, "OK").click();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            h.run_steps(1);
            let busy = h.state().clip_export_busy();
            if !busy {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "clip export never finished");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        h.run_steps(2);
        let file = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        let (_, audio) = craft_audio::decode(&std::fs::read(file).unwrap(), None).unwrap();
        let over = audio.channels.iter().flatten().any(|x| x.abs() > 1.0);
        assert_eq!(over, float, "{name}");
        let ui = &h.state().ui;
        assert_eq!(ui.status.contains("Cut off at full scale: 1"), !float, "{}", ui.status);
        assert_eq!(ui.announcement, ui.status, "the outcome is announced");
    }
}
