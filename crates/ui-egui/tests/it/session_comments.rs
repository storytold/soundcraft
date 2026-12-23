use egui::accesskit::Role;
use egui::{Event, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

/// The comments in the Metadata Inspector are an edit, as a track's comments are. They had no Undo step of their own, so
/// Undo took back the edit before them and threw them away with it.
#[test]
fn undo_takes_back_the_session_comments_and_not_the_edit_before_them() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Vox"})).unwrap();
    app.ui.show_metadata = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(2);
    h.get_by_role_and_label(Role::MultilineTextInput, "Session comments").click();
    h.run_steps(2);
    for typed in ["Mix ", "2"] {
        h.event(Event::Text(typed.into()));
        h.run_steps(1);
    }
    let after = |h: &mut Harness<'_, SoundApp>, command: &str| {
        h.state_mut().run(command, json!({})).unwrap();
        let s = h.state().engine.session();
        (s.comments.clone(), s.tracks.len())
    };
    assert_eq!(h.state().engine.session().comments, "Mix 2");
    assert_eq!(after(&mut h, "edit.undo"), (String::new(), 1), "one step for what was typed");
    assert_eq!(after(&mut h, "edit.redo"), ("Mix 2".to_string(), 1));
}
