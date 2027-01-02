//! Import Audio's Browse button lets the user select several files at once (#1089).
use egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};
use soundcraft_ui_egui::{Services, SoundApp, dialogs::Dialog};
use std::path::PathBuf;

fn browse(picked: Vec<PathBuf>) -> Harness<'static, SoundApp> {
    let pick_open_many: Box<dyn Fn(&str) -> Vec<PathBuf>> = Box::new(move |purpose| {
        assert_eq!(purpose, "file.import_audio");
        picked.clone()
    });
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services { pick_open_many: Some(pick_open_many), ..Default::default() });
    assert!(app.dialogs.open_for_command(&app.engine, "file.import_audio"));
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
    h.run_steps(1);
    h
}

/// One file comes in like several do: without another click, which was easy to miss (#4553).
#[test]
fn browse_imports_the_chosen_files_and_closes_the_dialog() {
    for picked in [&["/nope/a.wav"][..], &["/nope/a.wav", "/nope/b.wav"]] {
        let h = browse(picked.iter().map(PathBuf::from).collect());
        assert!(h.state().dialogs.open.is_none(), "{picked:?}");
        assert!(h.state().imports.busy() || !h.state().ui.status.is_empty(), "{picked:?} was queued");
    }
}

#[test]
fn browse_that_is_cancelled_keeps_the_dialog() {
    let h = browse(Vec::new());
    assert!(matches!(h.state().dialogs.open, Some(Dialog::PathPrompt { .. })));
    assert!(!h.state().imports.busy());
}
