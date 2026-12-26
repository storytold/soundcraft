use egui::os::OperatingSystem;
use egui::{Key, Modifiers};
use soundcraft_ui_egui::{MainWindow, Services, SoundApp, menus, shortcuts};

const MAC_CMD: Modifiers = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };

fn press(ctx: &egui::Context, app: &mut SoundApp, key: Key, modifiers: Modifiers) {
    let events = [true, false].map(|pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }).to_vec();
    ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| shortcuts::handle(app, ui.ctx())).textures_delta.clear();
}

#[test]
fn window_shortcuts_open_and_close_windows() {
    let pc_ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    for (os, cmd) in [(OperatingSystem::Mac, MAC_CMD), (OperatingSystem::Windows, pc_ctrl), (OperatingSystem::Nix, pc_ctrl)] {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let ctx = egui::Context::default();
        ctx.set_os(os);
        for key in [Key::Num1, Key::Num3, Key::Num4, Key::Num5, Key::Num9] {
            press(&ctx, &mut app, key, cmd);
        }
        press(&ctx, &mut app, Key::M, Modifiers { alt: true, ..cmd });
        let ui = &app.ui;
        assert!(
            ui.show_transport && ui.show_big_counter && ui.show_automation && ui.show_memory_locations && ui.show_video && ui.narrow_mix,
            "{os:?}"
        );
        press(&ctx, &mut app, Key::W, cmd);
        assert!(!app.ui.show_transport && !app.ui.show_big_counter && !app.ui.show_memory_locations, "{os:?}");
    }
}

#[test]
fn cmd_ctrl_equals_opens_the_score_editor_on_a_mac() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let ctx = egui::Context::default();
    ctx.set_os(OperatingSystem::Mac);
    press(&ctx, &mut app, Key::Equals, Modifiers { ctrl: true, ..MAC_CMD });
    assert!(app.ui.show_score);
    assert_eq!(app.ui.window, MainWindow::Edit);
    press(&ctx, &mut app, Key::Equals, MAC_CMD);
    assert_eq!(app.ui.window, MainWindow::Mix);
}

#[test]
fn cmd_comma_opens_settings_on_a_mac() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let ctx = egui::Context::default();
    ctx.set_os(OperatingSystem::Mac);
    app.engine.transport.playing = true;
    press(&ctx, &mut app, Key::Comma, MAC_CMD);
    assert!(!app.ui.show_preferences, "Settings is unavailable during playback");
    app.engine.transport.playing = false;
    press(&ctx, &mut app, Key::Comma, Modifiers::CTRL);
    assert!(!app.ui.show_preferences, "Control+Comma is distinct from Command+Comma");
    press(&ctx, &mut app, Key::Comma, MAC_CMD);
    assert!(app.ui.show_preferences);
}

#[test]
fn settings_shortcut_can_be_reassigned_cleared_and_reset() {
    use serde_json::json;

    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let ctx = egui::Context::default();
    ctx.set_os(OperatingSystem::Mac);
    // Draw the window once, so commands know they run on a Mac.
    soundcraft_ui_egui::framework::install_headless(&ctx);
    ctx.run_ui(egui::RawInput::default(), |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    })
    .textures_delta
    .clear();
    press(&ctx, &mut app, Key::Comma, MAC_CMD);
    assert!(app.ui.show_preferences);
    app.ui.show_preferences = false;

    app.run("ui.shortcut", json!({"command": "setup.preferences", "shortcut": "Cmd+Alt+F9"})).unwrap();
    press(&ctx, &mut app, Key::Comma, MAC_CMD);
    assert!(!app.ui.show_preferences, "the old shortcut was released");
    let keys = Modifiers { alt: true, ..MAC_CMD };
    press(&ctx, &mut app, Key::F9, keys);
    assert!(app.ui.show_preferences, "the assigned shortcut opens Settings once");
    app.ui.show_preferences = false;

    app.run("ui.shortcut", json!({"command": "setup.preferences", "shortcut": null})).unwrap();
    press(&ctx, &mut app, Key::Comma, MAC_CMD);
    assert!(!app.ui.show_preferences, "clearing does not restore the default shortcut");
    press(&ctx, &mut app, Key::F9, keys);
    assert!(!app.ui.show_preferences, "the cleared shortcut does not open Settings");
    app.run("ui.shortcut", json!({"command": "setup.preferences", "reset": true})).unwrap();
    press(&ctx, &mut app, Key::Comma, MAC_CMD);
    assert!(app.ui.show_preferences, "reset restores the platform default");
}

#[test]
fn command_m_inverts_selected_clips_once_per_press() {
    use serde_json::json;

    let pc_ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    for (os, cmd) in [(OperatingSystem::Mac, MAC_CMD), (OperatingSystem::Windows, pc_ctrl), (OperatingSystem::Nix, pc_ctrl)] {
        let mut engine = soundcraft_engine::demo::demo_engine();
        let ids: Vec<_> = engine.session().tracks.iter().flat_map(|t| t.clips()).take(3).map(|c| c.id).collect();
        assert_eq!(ids.len(), 3);
        for (id, muted) in ids.iter().zip([false, true, false]) {
            engine.session_mut().find_clip_mut(*id).unwrap().muted = muted;
        }
        let mut app = SoundApp::new(engine, None, Services::default());
        app.run("edit.select", json!({"clips": [ids[0].0, ids[1].0]})).unwrap();
        let selected = app.engine.session().edit.selected_clips.clone();
        let depth = app.engine.undo_history().len();
        let states = |app: &SoundApp| ids.iter().map(|id| app.engine.session().find_clip(*id).unwrap().1.muted).collect::<Vec<_>>();
        let ctx = egui::Context::default();
        ctx.set_os(os);
        let announcements = app.ui.announcements;
        press(&ctx, &mut app, Key::M, cmd);
        assert_eq!(states(&app), [true, false, false], "{os:?}");
        assert_eq!(app.engine.undo_history().len(), depth + 1);
        assert_eq!(app.ui.announcement, "Inverted mute on 2 clips");
        assert_eq!(app.ui.announcements, announcements + 1);

        press(&ctx, &mut app, Key::M, cmd);
        assert_eq!(states(&app), [false, true, false], "{os:?}");
        assert_eq!(app.engine.session().edit.selected_clips, selected);
        assert_eq!(app.engine.undo_history().len(), depth + 2);
        assert_eq!(app.ui.announcement, "Inverted mute on 2 clips");
        assert_eq!(app.ui.announcements, announcements + 2);

        app.run("edit.select", json!({"clips": [ids[0].0]})).unwrap();
        menus::invoke_menu(&mut app, "edit.invert_clip_mute", "Edit > Invert Clip Mute");
        assert_eq!(states(&app), [true, true, false], "{os:?}");
        assert_eq!(app.ui.announcement, "Inverted mute on 1 clip");
        assert_eq!(app.ui.announcement, app.ui.status);
        assert_eq!(app.ui.announcements, announcements + 3);

        assert_eq!(app.run("edit.invert_clip_mute", json!({"clips": []})).unwrap(), json!({"clips": 0}));
        assert_eq!(app.ui.announcements, announcements + 3, "an empty target makes no announcement");
    }
}
