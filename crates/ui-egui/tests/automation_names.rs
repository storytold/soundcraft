//! The colour of an automation mode's name on its selector in the Edit and Mix windows, at rest and with the pointer
//! on it, read from real frames in both themes.
//!
//! Its own test binary, as `mix_folder_colours.rs` is: the palette is process-wide, so switching themes here would
//! race the shared `it` binary's tests.

use egui::accesskit::Role;
use egui::epaint::Shape;
use egui::{Color32, Rect, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::theme::Tokens;
use soundcraft_ui_egui::{Services, SoundApp};

const MODES: [&str; 3] = ["write", "touch", "latch"];

fn window(command: &str, light: bool) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("ui.theme", json!({"mode": if light { "light" } else { "dark" }})).unwrap();
    for mode in MODES {
        app.run("track.new", json!({"name": mode})).unwrap();
        app.run("mix.automation_mode", json!({"track": mode, "mode": mode})).unwrap();
    }
    app.run("track.new", json!({"name": "Main", "kind": "master"})).unwrap();
    app.run("mix.automation_mode", json!({"track": "Main", "mode": "write"})).unwrap();
    app.run(command, json!({"value": true})).unwrap();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

/// The colour of the text painted in `r`.
fn ink(h: &Harness<'_, SoundApp>, r: Rect) -> Color32 {
    fn find(shape: &Shape, r: Rect) -> Option<Color32> {
        match shape {
            Shape::Vec(list) => list.iter().find_map(|s| find(s, r)),
            Shape::Text(t) if !t.galley.text().is_empty() && r.contains(t.visual_bounding_rect().center()) => Some(
                t.override_text_color
                    .or_else(|| t.galley.job.sections.first().map(|s| s.format.color).filter(|c| *c != Color32::PLACEHOLDER))
                    .unwrap_or(t.fallback_color),
            ),
            _ => None,
        }
    }
    h.output().shapes.iter().find_map(|c| find(&c.shape, r)).expect("the selector shows its mode")
}

#[test]
fn a_modes_name_changes_only_while_the_pointer_is_on_it() {
    for light in [false, true] {
        for command in ["window.edit", "window.mix"] {
            let mut h = window(command, light);
            let t = Tokens::current();
            let edit = command == "window.edit";
            for (track, rest, hovered) in [
                ("write", t.auto_write, t.auto_write_hover),
                ("touch", t.auto_touch, t.auto_touch_hover),
                ("latch", t.auto_latch, t.auto_latch_hover),
                ("Main", t.auto_write, t.auto_write_hover),
            ] {
                // The Mix window shows every mode that writes in one colour.
                let (rest, hovered) = if edit { (rest, hovered) } else { (t.auto_write, t.auto_write_hover) };
                let r = h.get_by_role_and_label(Role::ComboBox, &format!("Automation mode for {track}")).rect();
                let what = format!("{track}, {command}, light {light}");
                h.hover_at(pos2(1.0, 1.0));
                h.run_steps(3);
                assert_eq!(ink(&h, r), rest, "at rest: {what}");
                h.hover_at(r.center());
                h.run_steps(3);
                assert_eq!(ink(&h, r), hovered, "under the pointer: {what}");
                assert_eq!(rest == hovered, light, "only Dark needs a lighter name: {what}");
                h.hover_at(pos2(1.0, 1.0));
                h.run_steps(3);
                assert_eq!(ink(&h, r), rest, "after the pointer left: {what}");
            }
        }
    }
}
