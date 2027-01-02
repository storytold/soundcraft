//! Bounce Mix starts in the session's folder and has a Browse button for the file (#186).
use craft_audio::EncodeFormat;
use egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};
use soundcraft_ui_egui::{Services, SoundApp, dialogs::Dialog};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[test]
fn bounce_starts_in_the_session_folder_and_browse_picks_the_file_and_format() {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&asked);
    let pick_save: Box<dyn Fn(&str, &Path) -> Option<PathBuf>> = Box::new(move |purpose, default| {
        log.borrow_mut().push((purpose.to_string(), default.to_path_buf()));
        Some("/Mixes/Final Mix.FLAC".into())
    });
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.path = Some("/Songs/Midnight Groove/Midnight Groove.scraft".into());
    let mut app = SoundApp::new(engine, None, Services { pick_save: Some(pick_save), ..Default::default() });
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    h.get_by_label("Browse…").click();
    h.run_steps(3);
    let default = PathBuf::from("/Songs/Midnight Groove/Midnight Groove Bounce.wav");
    assert_eq!(*asked.borrow(), vec![("file.bounce_mix".to_string(), default)]);
    match &h.state().dialogs.open {
        Some(Dialog::Bounce { path, format, .. }) => assert_eq!((path.as_str(), *format), ("/Mixes/Final Mix.FLAC", EncodeFormat::Flac)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn bounce_of_a_session_with_a_relative_path_starts_in_the_default_folder() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.path = Some("Midnight Groove.scraft".into());
    let name = engine.session().name.clone();
    let mut app = SoundApp::new(engine, None, Services::default());
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    let mut fresh = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    assert!(fresh.dialogs.open_for_command(&fresh.engine, "file.bounce_mix"));
    match (&app.dialogs.open, &fresh.dialogs.open) {
        (Some(Dialog::Bounce { path, .. }), Some(Dialog::Bounce { path: unsaved, .. })) => {
            assert_ne!(path.as_str(), format!("/{name} Bounce.wav"));
            assert_eq!(path, unsaved, "the same folder as a session never saved");
        }
        other => panic!("{other:?}"),
    }
}

/// A picked name that already says the format is written as picked: `Mix.aifc` is not turned
/// into `Mix.aif`, a file the save dialog never asked about.
#[test]
fn bounce_keeps_an_extension_that_names_the_format() {
    use soundcraft_ui_egui::dialogs::bounce_path;
    for (path, format, written) in [
        ("/Mixes/Mix.aifc", EncodeFormat::Aiff, "/Mixes/Mix.aifc"),
        ("/Mixes/Mix.AIFF", EncodeFormat::Aiff, "/Mixes/Mix.AIFF"),
        ("/Mixes/Mix.bwf", EncodeFormat::Wav, "/Mixes/Mix.bwf"),
        ("/Mixes/Mix.aifc", EncodeFormat::Flac, "/Mixes/Mix.flac"),
        ("/Mixes/Mix.wav", EncodeFormat::Aiff, "/Mixes/Mix.aif"),
        ("/Mixes/Mix", EncodeFormat::Wav, "/Mixes/Mix.wav"),
    ] {
        assert_eq!(bounce_path(path, format), PathBuf::from(written), "{path} as {format:?}");
    }
}

#[test]
fn bounce_delivery_rate_defaults_to_session_rate() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.session_mut().sample_rate = soundcraft_time::SampleRate::new(96_000).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    assert!(matches!(app.dialogs.open, Some(Dialog::Bounce { sample_rate: 96_000, .. })));
}

/// Escape in the menu of the File field closes the menu, and the next one the dialog.
#[test]
fn escape_in_the_file_fields_menu_leaves_the_bounce_open() {
    use egui::{Event, Key, Modifiers, PointerButton, accesskit::Role};
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let pos = h.get_by_role_and_label(Role::TextInput, "File").rect().center();
    h.event(Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
    let menu = |h: &Harness<'_, SoundApp>| h.query_by_role_and_label(Role::MenuItem, "Select All").is_some();
    assert!(menu(&h), "a right-click opens the field's menu");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(!menu(&h) && h.state().dialogs.open.is_some(), "the first Escape closes the menu only");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.state().dialogs.open.is_none(), "the second closes the dialog");
}

/// Choosing a row in the Bounce Mix File field's right-click menu by keyboard (Down + Enter) or mouse
/// runs the edit command without starting a bounce or closing the dialog.
#[test]
fn enter_and_click_in_the_file_fields_menu_run_select_all_and_keep_bounce_open() {
    use egui::{Event, Key, Modifiers, PointerButton, accesskit::Role};
    for by_keyboard in [true, false] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
        let mut h =
            Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(&ui.ctx().clone());
                    app.ui(ui);
                },
                app,
            );
        h.run_steps(3);
        let pos = h.get_by_role_and_label(Role::TextInput, "File").rect().center();
        h.event(Event::PointerMoved(pos));
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.run_steps(2);
        }
        let select_all = h.get_by_role_and_label(Role::MenuItem, "Select All");
        let item_pos = select_all.rect().center();
        if by_keyboard {
            for _ in 0..8 {
                if h.get_by_role_and_label(Role::MenuItem, "Select All").is_focused() {
                    break;
                }
                h.key_press(Key::ArrowDown);
                h.run_steps(2);
            }
            assert!(h.get_by_role_and_label(Role::MenuItem, "Select All").is_focused(), "Down reaches Select All in the field's menu");
            h.key_press(Key::Enter);
            h.run_steps(3);
        } else {
            h.event(Event::PointerMoved(item_pos));
            h.step();
            for pressed in [true, false] {
                h.event(Event::PointerButton { pos: item_pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
                h.step();
            }
            h.run_steps(4);
        }
        assert!(h.state().dialogs.open.is_some(), "by_keyboard={by_keyboard}: Bounce Mix stays open");
        assert!(h.query_by_role_and_label(Role::MenuItem, "Select All").is_none(), "by_keyboard={by_keyboard}: the menu closed");
        h.event(Event::Text("MasterMix.wav".into()));
        h.run_steps(3);
        let value = h.get_by_role_and_label(Role::TextInput, "File").value();
        assert_eq!(value.as_deref(), Some("MasterMix.wav"), "by_keyboard={by_keyboard}: Select All selected the whole path so typing replaced it");
    }
}

/// First Escape closes Bounce Mix even from its Custom sample-rate number field and with RootEnv::escape_leaves_fields.
#[test]
fn escape_closes_bounce_mix_from_custom_sample_rate_on_first_press() {
    use egui::{Key, accesskit::Role};
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    let step = |h: &mut Harness<'_, SoundApp>, count: usize| {
        for _ in 0..count {
            let raw = h.input().clone();
            let ctx = h.ctx.clone();
            h.state_mut().before_input(&ctx, &raw);
            h.step();
        }
    };
    step(&mut h, 4);
    h.get_by_role_and_label(Role::SpinButton, "Custom").focus();
    step(&mut h, 3);
    h.key_press(Key::Escape);
    step(&mut h, 3);
    assert!(h.state().dialogs.open.is_none(), "first Escape closes Bounce Mix from Custom sample rate");
}
