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
        let zoomed = if zoom_in { z.samples_per_px < before } else { z.samples_per_px > before };
        assert!(zoomed, "{key:?} zooms {}", if zoom_in { "in" } else { "out" });
        let x = (at - z.scroll) as f64 / z.samples_per_px;
        let middle = f64::from(x1 - x0) / 2.0;
        assert!((x - middle).abs() < 2.0, "{key:?}: insertion point at {x}px, timeline middle at {middle}px");
    }
}

fn frame(ctx: &egui::Context, app: &mut SoundApp, modifiers: Modifiers, mut events: Vec<egui::Event>) {
    events.insert(0, egui::Event::ModifiersChanged(modifiers));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1600.0, 1000.0));
    ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    })
    .textures_delta
    .clear();
}

/// A Zoom tool click zooms around the clicked spot, not the insertion point: what was under the
/// pointer stays under it.
#[test]
fn zoom_tool_click_holds_the_clicked_spot_not_the_insertion_point() {
    for (modifiers, zoom_in) in [(Modifiers::NONE, true), (Modifiers::ALT, false)] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let ctx = egui::Context::default();
        soundcraft_ui_egui::framework::install_headless(&ctx);
        frame(&ctx, &mut app, Modifiers::NONE, vec![]);
        frame(&ctx, &mut app, Modifiers::NONE, vec![]);
        app.run("edit.tool", json!({"tool": "zoom"})).unwrap();
        app.run("view.scroll", json!({"to": 4_800_000})).unwrap();
        let [x0, _, x1, _] = app.edit_layout.timeline;
        let kick = app.engine.session().track_by_name("Kick").unwrap().id.0;
        let row = app.edit_layout.rows.iter().find(|(id, _)| *id == kick).unwrap().1;
        let sample_at = |app: &SoundApp, x: f32| {
            let z = app.engine.session().edit.zoom;
            z.scroll as f64 + f64::from(x - x0) * z.samples_per_px
        };
        // The insertion point near the left edge, the click near the right.
        let insertion = soundcraft_time::to_samples(sample_at(&app, x0 + 100.0));
        app.run("edit.select", json!({"start": insertion, "end": insertion})).unwrap();
        let at = egui::pos2(x0 + (x1 - x0) * 0.8, row[1] + 10.0);
        let (before, spp) = (sample_at(&app, at.x), app.engine.session().edit.zoom.samples_per_px);
        frame(&ctx, &mut app, modifiers, vec![egui::Event::PointerMoved(at)]);
        for pressed in [true, false] {
            frame(&ctx, &mut app, modifiers, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers }]);
        }
        frame(&ctx, &mut app, Modifiers::NONE, vec![]);
        let z = app.engine.session().edit.zoom;
        let zoomed = if zoom_in { z.samples_per_px < spp } else { z.samples_per_px > spp };
        assert!(zoomed, "{modifiers:?} zooms {}", if zoom_in { "in" } else { "out" });
        let drift = (sample_at(&app, at.x) - before).abs() / z.samples_per_px;
        assert!(drift < 1.0, "{modifiers:?}: the clicked spot moved {drift}px");
    }
}
