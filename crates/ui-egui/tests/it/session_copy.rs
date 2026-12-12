use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn copy_dialog_blocks_missing_audio_and_cancel_still_works() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let source = app.engine.session().sources[0].id;
    app.engine.session_mut().pool.remove(source);
    assert!(app.dialogs.open_for_command(&app.engine, "session.save_copy"));
    let dest = std::env::temp_dir().join(format!("soundcraft-session-copy-ui-{}.scraft", std::process::id()));
    let Dialog::PathPrompt { path, .. } = app.dialogs.open.as_mut().unwrap() else { panic!("missing path prompt") };
    *path = dest.to_string_lossy().into_owned();

    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(3);
    h.get_by_label("Copy");
    h.get_by_label("Restore missing or invalid audio before copying (missing: 1, invalid: 0).");
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
    assert!(h.state().dialogs.open.is_some());
    assert!(!dest.exists());
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().dialogs.open.is_none());
    assert!(!dest.exists());
}
