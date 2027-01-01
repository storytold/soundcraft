use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use soundcraft_ui_egui::{Services, SoundApp};

/// Window › Loudness opens a window with the five readings and Reset; with nothing played each
/// reading is a dash, and `meters.loudness` answers `null` for it (issue #1633).
#[test]
fn the_loudness_window_opens_and_reads_nothing_before_playback() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    assert_eq!(app.run("window.loudness", json!({})).unwrap(), json!({"value": true}));
    let read = app.run("meters.loudness", json!({})).unwrap();
    // No audio engine in a test: nothing can be measured, and the answer says so.
    assert_eq!(read["available"], json!(false));
    for key in ["momentary_lufs", "short_term_lufs", "integrated_lufs", "max_momentary_lufs", "true_peak_db"] {
        assert_eq!(read[key], Value::Null, "{key}");
    }
    assert_eq!(app.run("meters.loudness_reset", json!({})).unwrap(), read);
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    // Each reading shows a dash; a screen reader gets its label and "not measured" as one name.
    for label in ["Momentary", "Short-term", "Integrated", "Max momentary", "True peak"] {
        h.get_by_label(label);
        h.get_by_label(&format!("{label}: not measured"));
    }
    h.get_by_label("Reset").click();
    h.run_steps(2);
    assert_eq!(h.state_mut().run("window.loudness", json!({})).unwrap(), json!({"value": false}));
    h.run_steps(2);
    assert!(h.query_by_label("Integrated").is_none());
}

/// Hide All Floating Windows hides the Loudness window with the others.
#[test]
fn hide_all_floating_windows_hides_the_loudness_window() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    assert_eq!(app.run("window.loudness", json!({})).unwrap(), json!({"value": true}));
    app.run("window.hide_floating", json!({})).unwrap();
    assert_eq!(app.run("window.loudness", json!({})).unwrap(), json!({"value": true}), "it was hidden, so this shows it again");
}

#[test]
fn loudness_readings_can_be_selected_and_copied_while_keeping_accessible_names() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("window.loudness", json!({})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    let rect = h.get_by_label("Momentary: not measured").rect();
    let start = egui::pos2(rect.left() + 1.0, rect.center().y);
    let end = egui::pos2(rect.right() - 1.0, rect.center().y);
    h.event(egui::Event::PointerMoved(start));
    h.event(egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    h.event(egui::Event::PointerMoved(end));
    h.step();
    h.event(egui::Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.step();
    h.event(egui::Event::Copy);
    h.step();
    let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(text) => Some(text.as_str()),
        _ => None,
    });
    assert!(copied.is_some_and(|t| !t.is_empty() && "– LUFS".contains(t)), "loudness value should copy selected text, got {copied:?}");
}
