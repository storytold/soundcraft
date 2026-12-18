use egui::os::OperatingSystem;
use egui::{Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn e_fits_the_selection_to_the_edit_window_and_the_button_goes_back() {
    for os in [OperatingSystem::Mac, OperatingSystem::Windows, OperatingSystem::Nix] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let bass = app.engine.session().track_by_name("Bass").unwrap().id.0;
        app.engine.execute("edit.select", &json!({"tracks": [bass], "start": 96_000, "end": 192_000})).unwrap();
        let mut h = Harness::builder()
            .with_context_setup(soundcraft_ui_egui::framework::install_headless)
            .with_size(vec2(1600.0, 1000.0))
            .with_os(os)
            .build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(&ui.ctx().clone());
                    app.ui(ui);
                },
                app,
            );
        h.run_steps(5);
        let view = |a: &SoundApp| (a.engine.session().edit.zoom, a.edit_layout.rows.clone(), a.edit_layout.scroll_y);
        let before = view(h.state());
        h.state_mut().engine.execute("options.keyboard_focus", &json!({"focus": "none"})).unwrap();
        h.key_press(Key::E);
        h.run_steps(1);
        assert_eq!(view(h.state()), before, "{os:?}");

        h.state_mut().engine.execute("options.keyboard_focus", &json!({"focus": "commands"})).unwrap();
        h.key_press(Key::E);
        h.run_steps(1);
        let [x0, y0, x1, y1] = h.state().edit_layout.timeline;
        let zoom = h.state().engine.session().edit.zoom;
        assert_eq!(zoom.scroll, 96_000, "{os:?}");
        assert!((f64::from(x1 - x0) * zoom.samples_per_px - 96_000.0).abs() < 1.0, "{os:?}");
        let row = h.state().edit_layout.rows.iter().find(|(id, _)| *id == bass).unwrap().1;
        assert_eq!(row[1], y0, "{os:?}");
        assert!((row[3] + 1.0 - y1).abs() < 1.0, "{os:?}: {row:?} in {y0}..{y1}");

        h.get_by_label("Zoom Toggle (E)").click();
        h.run_steps(1);
        assert_eq!(view(h.state()), before, "{os:?}");
    }
}

#[test]
fn alt_shift_e_and_an_alt_click_cancel_zoom_toggle_and_keep_the_zoomed_view() {
    for os in [OperatingSystem::Mac, OperatingSystem::Windows, OperatingSystem::Nix] {
        for alt_click in [false, true] {
            let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
            let bass = app.engine.session().track_by_name("Bass").unwrap().id.0;
            app.engine.execute("edit.select", &json!({"tracks": [bass], "start": 96_000, "end": 192_000})).unwrap();
            let mut h = Harness::builder()
                .with_context_setup(soundcraft_ui_egui::framework::install_headless)
                .with_size(vec2(1600.0, 1000.0))
                .with_os(os)
                .build_ui_state(
                    |ui, app: &mut SoundApp| {
                        app.logic(&ui.ctx().clone());
                        app.ui(ui);
                    },
                    app,
                );
            h.run_steps(5);
            let view = |a: &SoundApp| (a.engine.session().edit.zoom, a.edit_layout.rows.clone(), a.edit_layout.scroll_y);
            let before = view(h.state());
            h.get_by_label("Zoom Toggle (E)").click();
            h.run_steps(1);
            let zoomed = view(h.state());
            assert_ne!(zoomed, before, "{os:?}");

            if alt_click {
                h.get_by_label("Zoom Toggle (E)").click_modifiers(Modifiers::ALT);
            } else {
                h.key_press_modifiers(Modifiers::ALT | Modifiers::SHIFT, Key::E);
            }
            h.run_steps(2);
            let how = if alt_click { "Alt-click" } else { "Alt+Shift+E" };
            assert_eq!(h.state().engine.session().edit.zoom_toggle, None, "{os:?} {how}");
            assert_eq!(view(h.state()), zoomed, "{os:?} {how} keeps the zoomed view");

            // The next toggle zooms in from here and goes back here, not to the view before the cancel.
            h.get_by_label("Zoom Toggle (E)").click();
            h.run_steps(1);
            assert!(h.state().engine.session().edit.zoom_toggle.is_some(), "{os:?} {how}");
            h.get_by_label("Zoom Toggle (E)").click();
            h.run_steps(1);
            assert_eq!(view(h.state()), zoomed, "{os:?} {how}");
        }
    }
}

#[test]
fn opening_a_session_while_zoom_toggle_is_on_keeps_its_tracks_in_view() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let last = app.engine.session().tracks.last().unwrap().id.0;
    app.engine.execute("edit.select", &json!({"tracks": [last], "start": 96_000, "end": 192_000})).unwrap();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 500.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(5);
    // Scroll well down, then turn the toggle on, so it holds a deep offset to go back to.
    h.state_mut().edit_layout.scroll_y = 2_000.0;
    h.run_steps(1);
    h.state_mut().engine.execute("view.zoom_toggle", &json!({})).unwrap();
    h.run_steps(2);
    assert!(h.state().edit_layout.scroll_y > 0.0, "the demo session scrolls");
    let mut one = soundcraft_engine::model::Session::default();
    let only = one.add_track(soundcraft_engine::model::TrackKind::Audio, soundcraft_engine::model::ChannelFormat::Mono, None).0;
    h.state_mut().engine.replace_session(one);
    h.run_steps(3);
    let [_, y0, _, y1] = h.state().edit_layout.timeline;
    let row = h.state().edit_layout.rows.iter().find(|(id, _)| *id == only).unwrap().1;
    assert!(row[1] >= y0 - 1.0 && row[1] < y1, "the only track is in view: {row:?} in {y0}..{y1}");
}
