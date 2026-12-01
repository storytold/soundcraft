//! Keyboard counter entry through the full application and its accessibility tree.

use egui::{Event, Key, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_time::Range;
use soundcraft_ui_egui::{Services, SoundApp, framework};

/// A focused counter keeps typing provisional until Enter commits through transport commands.
#[test]
fn counter_keyboard_entry_uses_real_focus_and_commits_on_enter() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("view.main_counter", json!({"format": "samples"})).unwrap();
    app.run("edit.select", json!({"start": 100, "end": 300})).unwrap();
    let mut harness = Harness::builder().with_context_setup(framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    harness.run_steps(5);
    harness.get_by_label("Main Counter").click();
    harness.run_steps(3);
    assert!(harness.get_by_label("Main Counter").is_focused());
    harness.event(Event::Text("200".into()));
    harness.run_steps(2);
    assert_eq!(harness.state().engine.session().edit.selection, Range::new(100, 300));
    harness.key_press(Key::Enter);
    harness.run_steps(3);
    assert_eq!(harness.state().engine.session().edit.selection, Range::point(200));
    assert_eq!(harness.state().engine.transport.position, 200);
}
