//! #2004: the Color Palette's 23 × 3 swatches, worked from the keyboard.

use egui::accesskit::{Role, Toggled};
use egui::{Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use soundcraft_model::{TrackId, palette_color};
use soundcraft_ui_egui::{Services, SoundApp};

fn palette_open_on(track: &str) -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let id = app.engine.session().tracks.iter().find(|t| t.name == track).map(|t| t.id).unwrap();
    app.engine.session_mut().edit.selected_tracks = vec![id];
    app.ui.show_color_palette = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    (h, id)
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.key_press_modifiers(Modifiers::NONE, key);
    h.run_steps(2);
}

fn focused_name(h: &Harness<'_, SoundApp>) -> Option<String> {
    h.query_by(|n| n.is_focused()).and_then(|n| n.accesskit_node().label())
}

#[test]
fn arrow_keys_walk_the_swatches_and_space_colours_the_track() {
    let (mut h, keys) = palette_open_on("Keys");
    h.get_by_role_and_label(Role::Button, "Color 23, row 1").focus();
    h.run_steps(2);
    press(&mut h, Key::ArrowRight);
    assert_eq!(focused_name(&h).as_deref(), Some("Color 23, row 1"), "the focus stops at the end of a row");
    press(&mut h, Key::Home);
    press(&mut h, Key::ArrowRight);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::ArrowDown);
    assert_eq!(focused_name(&h).as_deref(), Some("Color 2, row 3"), "Home, Right and Down move by swatch and stop at the last row");
    press(&mut h, Key::ArrowUp);
    press(&mut h, Key::Space);
    let chosen = palette_color(1, 1);
    assert_eq!(h.state().engine.session().track(keys).map(|t| t.color), chosen, "Space applies the focused swatch");
    assert_eq!(
        h.get_by_role_and_label(Role::Button, "Color 2, row 2").accesskit_node().toggled(),
        Some(Toggled::True),
        "the track's colour is marked as chosen, not by its colour alone"
    );
    assert_eq!(h.get_by_role_and_label(Role::Button, "Color 3, row 2").accesskit_node().toggled(), Some(Toggled::False));
    assert_eq!(focused_name(&h).as_deref(), Some("Color 2, row 2"), "the focus stays on the swatch");
}
