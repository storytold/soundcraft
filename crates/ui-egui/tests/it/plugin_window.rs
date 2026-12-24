use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use soundcraft_ui_egui::{Services, SoundApp};

/// A plugin window taller than a short screen is clamped so its bottom remains visible.
#[test]
fn a_long_plugin_window_stays_on_a_short_screen() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.ui.plugin_windows = vec![(kick, 0)];
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1200.0, 500.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    let window = h.ctx.memory(|m| m.area_rect(egui::Id::unique(("plugin", kick.0, 0usize)))).unwrap();
    assert!(window.bottom() <= 500.0, "{window:?}");
}

/// Space plays and stops from a plugin window whose button has the keyboard, and the button doesn't take it as a press (#2007).
#[test]
fn space_plays_and_stops_from_a_focused_plugin_window_button() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.ui.plugin_windows = vec![(kick, 0)];
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    let bypassed = |h: &Harness<'_, SoundApp>| h.state().engine.session().track(kick).unwrap().mixer.inserts[0].as_ref().unwrap().bypass;
    let before = bypassed(&h);
    h.get_by_label("Bypass").focus();
    h.run_steps(2);
    assert!(h.ctx.memory(|m| m.focused()).is_some(), "the plugin window's Bypass button has the keyboard");
    let press = |h: &mut Harness<'_, SoundApp>| {
        let space =
            |pressed| egui::Event::Key { key: egui::Key::Space, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
        h.event(space(true));
        h.run_steps(1);
        h.event(space(false));
        h.run_steps(2);
    };
    press(&mut h);
    assert!(h.state().is_playing(), "Space starts playback from the plugin window");
    // Checked after each press: Bypass toggles, so a second press taken by the button would hide the first.
    assert_eq!(bypassed(&h), before, "Space doesn't also press the focused Bypass button");
    press(&mut h);
    assert!(!h.state().is_playing(), "Space stops playback from the plugin window");
    assert_eq!(bypassed(&h), before, "Space doesn't also press the focused Bypass button");
    assert!(h.ctx.memory(|m| m.focused()).is_some(), "the button keeps the keyboard");
}

/// A Space chord that runs no command, such as Alt+Space, still reaches the focused plugin window control (#2007).
#[test]
fn a_space_chord_that_runs_no_command_reaches_the_focused_plugin_window_button() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.ui.plugin_windows = vec![(kick, 0)];
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    let bypassed = |h: &Harness<'_, SoundApp>| h.state().engine.session().track(kick).unwrap().mixer.inserts[0].as_ref().unwrap().bypass;
    let before = bypassed(&h);
    h.get_by_label("Bypass").focus();
    h.run_steps(2);
    let alt_space = |pressed| egui::Event::Key { key: egui::Key::Space, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::ALT };
    h.event(alt_space(true));
    h.run_steps(1);
    h.event(alt_space(false));
    h.run_steps(2);
    assert!(!h.state().is_playing(), "Alt+Space runs no transport command");
    assert_ne!(bypassed(&h), before, "the focused Bypass button takes the Alt+Space press");
}

/// Undo and Save work while a plugin window's button has the keyboard, and Cut right after a key the button got does not
/// reach the clips (#2975).
#[test]
fn chords_work_from_a_focused_plugin_window_button() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let clip = app.engine.session().track_by_name("Kick").unwrap().clips()[0].id;
    app.run("edit.select", serde_json::json!({"clips": [clip.0]})).unwrap();
    app.ui.plugin_windows = vec![(kick, 0)];
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    let volume = |h: &Harness<'_, SoundApp>| h.state().engine.session().track(kick).unwrap().mixer.volume_db;
    let before = volume(&h);
    h.state_mut().run("mix.volume", serde_json::json!({"track": kick.0, "db": before - 7.0})).unwrap();
    h.get_by_label("Bypass").focus();
    h.run_steps(2);
    let press = |h: &mut Harness<'_, SoundApp>, keys: &[(egui::Key, egui::Modifiers)]| {
        for &(key, modifiers) in keys {
            h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
        }
        h.run_steps(2);
    };
    let cmd = egui::Modifiers::COMMAND;
    press(&mut h, &[(egui::Key::Num5, egui::Modifiers::NONE), (egui::Key::X, cmd)]);
    assert!(h.state().engine.session().find_clip(clip).is_some(), "not cut");
    press(&mut h, &[(egui::Key::Z, cmd)]);
    assert_eq!(volume(&h), before, "undone");
    press(&mut h, &[(egui::Key::S, cmd)]);
    assert!(h.state().dialogs.open.is_some(), "Save asks where");
}
