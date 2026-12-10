use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

/// Zoom In / Out from the keyboard bring an insertion point that is already on screen to the middle of
/// the timeline, the same place an off-screen one goes.
#[test]
fn zoom_keys_centre_an_on_screen_insertion_point_on_the_timeline() {
    for (key, zoom_in) in [(Key::CloseBracket, true), (Key::OpenBracket, false)] {
        let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let mut h =
            Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(&ui.ctx().clone());
                    app.ui(ui);
                },
                app,
            );
        h.run_steps(5);
        let [x0, _, x1, _] = h.state().edit_layout.timeline;
        assert!(x1 - x0 > 200.0, "the Edit window has a timeline");
        // Scrolled in from the session start, so zooming out has room to centre.
        h.state_mut().engine.execute("view.scroll", &json!({"to": 4_800_000})).unwrap();
        // An insertion point three quarters of the way across the visible timeline.
        let at = {
            let z = h.state().engine.session().edit.zoom;
            z.scroll + soundcraft_time::to_samples(f64::from(x1 - x0) * 0.75 * z.samples_per_px)
        };
        h.state_mut().engine.execute("edit.select", &json!({"start": at, "end": at})).unwrap();
        let before = h.state().engine.session().edit.zoom.samples_per_px;
        h.key_press_modifiers(Modifiers::COMMAND, key);
        h.run_steps(1);
        let z = h.state().engine.session().edit.zoom;
        assert_eq!(z.samples_per_px < before, zoom_in, "{key:?} zooms");
        let x = (at - z.scroll) as f64 / z.samples_per_px;
        let middle = f64::from(x1 - x0) / 2.0;
        assert!((x - middle).abs() < 2.0, "{key:?}: insertion point at {x}px, timeline middle at {middle}px");
    }
}
