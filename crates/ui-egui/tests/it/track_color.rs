//! The track colour wheel: opened by a click on a track's colour in the Edit and Mix windows, it colours the track, or all the
//! selected ones, while the pointer moves, in one undo step for each gesture.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::{Value, json};
use soundcraft_ui_egui::{Services, SoundApp};

fn harness(window: &str) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for name in ["Kick", "Bass", "Voice"] {
        app.run("track.new", json!({"name": name})).unwrap();
        app.run("track.color", json!({"tracks": [name], "color": [40, 90, 200]})).unwrap();
    }
    app.run(window, json!({})).unwrap();
    app.engine.session_mut().edit.selected_tracks.clear();
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1400.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    h
}

fn button(h: &mut Harness<'_, SoundApp>, pos: Pos2, button: PointerButton, pressed: bool) {
    h.hover_at(pos);
    h.event(Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

fn click(h: &mut Harness<'_, SoundApp>, at: Pos2) {
    button(h, at, PointerButton::Primary, true);
    button(h, at, PointerButton::Primary, false);
    h.run_steps(40);
}

fn state(h: &mut Harness<'_, SoundApp>) -> Value {
    h.state_mut().run("ui.track_color", json!({})).unwrap()
}

fn colors(h: &Harness<'_, SoundApp>) -> Vec<[u8; 3]> {
    h.state().engine.session().tracks.iter().map(|t| t.color).collect()
}

/// The colour strip at the end of a track's header.
fn strip(h: &Harness<'_, SoundApp>, track: usize) -> Pos2 {
    let (_, [_, y0, _, y1]) = h.state().edit_layout.rows[track];
    let plate = h.get_by_role_and_label(Role::Button, "Kick track name").rect();
    pos2(plate.min.x - 7.0, (y0 + y1) / 2.0)
}

const OLD: [u8; 3] = [40, 90, 200];

#[test]
fn the_wheel_opens_on_the_strip_and_one_drag_is_one_undo_step() {
    let mut h = harness("window.edit");
    let at = strip(&h, 1);
    click(&mut h, at);
    assert_eq!(state(&mut h)["open"], true);
    let wheel = h.get_by_role_and_label(Role::ColorWell, "Color wheel").rect();
    // Red is on the right, full at the rim.
    let rim = wheel.center() + vec2(wheel.width() / 2.0 + 20.0, 0.0);
    button(&mut h, wheel.center() + vec2(0.0, -30.0), PointerButton::Primary, true);
    for k in 1..=5 {
        h.hover_at(wheel.center() + vec2(0.0, -30.0) + (rim - wheel.center() + vec2(0.0, 30.0)) * (k as f32 / 5.0));
        h.run_steps(2);
    }
    assert_ne!(colors(&h)[1], OLD, "it is coloured while the pointer moves");
    button(&mut h, rim, PointerButton::Primary, false);
    let [r, g, b] = colors(&h)[1];
    assert!(r > 190 && g < 5 && b < 5, "{r} {g} {b}");
    assert_eq!((colors(&h)[0], colors(&h)[2]), (OLD, OLD));
    assert_eq!(state(&mut h)["open"], true, "it stays for another try");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(colors(&h)[1], OLD, "one step");
    assert_eq!(state(&mut h)["color"], json!(OLD), "and the wheel follows");
    // Work goes on beside it: a press elsewhere leaves it, and it is dragged away by its title.
    click(&mut h, pos2(900.0, 800.0));
    assert_eq!(state(&mut h)["open"], true);
    let before = h.get_by_role_and_label(Role::ColorWell, "Color wheel").rect();
    let title = before.center_top() - vec2(0.0, 36.0);
    button(&mut h, title, PointerButton::Primary, true);
    for k in 1..=5 {
        h.hover_at(title + vec2(60.0, 40.0) * k as f32);
        h.run_steps(2);
    }
    button(&mut h, title + vec2(300.0, 200.0), PointerButton::Primary, false);
    let moved = h.get_by_role_and_label(Role::ColorWell, "Color wheel").rect();
    assert!((moved.min - before.min - vec2(300.0, 200.0)).length() < 2.0, "{before:?} {moved:?}");
    // Another track's colour: the same window, where it was put.
    let at = strip(&h, 0);
    click(&mut h, at);
    let kick = h.state().engine.session().tracks[0].id.0;
    assert_eq!(state(&mut h)["tracks"], json!([kick]));
    assert_eq!(h.get_by_role_and_label(Role::ColorWell, "Color wheel").rect(), moved);
    // The cross in its corner closes it.
    let window = moved.expand(400.0);
    let cross = h.get_all_by_role(Role::Button).map(|n| (n.accesskit_node().label().unwrap_or_default(), n.rect()));
    let cross = cross.filter(|(l, r)| l == "Close window" && window.contains(r.center())).map(|(_, r)| r).next().expect("a cross");
    assert!(cross.center().y < moved.min.y && cross.center().x > moved.max.x, "{cross:?}");
    click(&mut h, cross.center());
    assert_eq!(state(&mut h)["open"], false);
}

#[test]
fn a_click_on_one_of_several_selected_tracks_colours_them_all() {
    let mut h = harness("window.edit");
    let ids: Vec<u64> = h.state().engine.session().tracks.iter().map(|t| t.id.0).collect();
    h.state_mut().run("edit.select", json!({"tracks": [ids[0], ids[2]]})).unwrap();
    h.run_steps(2);
    let at = strip(&h, 2);
    click(&mut h, at);
    h.get_by_role_and_label(Role::Button, "Color 3, row 1").click();
    h.run_steps(3);
    let now = colors(&h);
    assert!(now[0] == now[2] && now[0] != OLD && now[1] == OLD, "{now:?}");
    // A colour of one's own is kept, and taken again.
    h.state_mut().run("track.color", json!({"tracks": [ids[0]], "color": [1, 2, 3]})).unwrap();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "+").click();
    h.run_steps(2);
    assert_eq!(h.state().ui.my_colors.len(), 1);
    // The keyboard turns the wheel.
    h.get_by_role_and_label(Role::ColorWell, "Color wheel").focus();
    h.run_steps(2);
    h.state_mut().run("track.color", json!({"tracks": ids, "color": [200, 40, 40]})).unwrap();
    h.run_steps(2);
    h.key_press(Key::ArrowRight);
    h.run_steps(2);
    let [r, g, b] = colors(&h)[0];
    assert!(r == 200 && g > b, "towards yellow: {r} {g} {b}");
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert_eq!(state(&mut h)["open"], false);
}

#[test]
fn the_bands_of_a_mix_strip_open_it_too() {
    let mut h = harness("window.mix");
    let plate = h.get_by_role_and_label(Role::Button, "Bass track name").rect();
    // The band across the strip's foot, under the name.
    let foot = h.state().ui.mix_views.iter().any(|v| v == "color").then_some(plate.max.y + 17.0).unwrap();
    click(&mut h, pos2(plate.center().x, foot));
    let now = state(&mut h);
    let bass = h.state().engine.session().tracks[1].id.0;
    assert_eq!((now["open"].clone(), now["tracks"].clone()), (json!(true), json!([bass])));
    h.get_by_role_and_label(Role::Button, "Color 7, row 2").click();
    h.run_steps(3);
    assert_ne!(colors(&h)[1], OLD);
}

#[test]
fn the_window_renames_the_track_that_was_clicked() {
    let mut h = harness("window.edit");
    let at = strip(&h, 1);
    click(&mut h, at);
    h.run_steps(3);
    let id = h.state().engine.session().tracks[1].id;
    let field = h.get_by_role_and_label(Role::TextInput, "Name");
    field.focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.get_by_role_and_label(Role::TextInput, "Name").type_text("Voix");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().engine.session().track(id).unwrap().name, "Voix");
    h.get_by_role_and_label(Role::ColorWell, "Color wheel");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_ne!(h.state().engine.session().track(id).unwrap().name, "Voix", "one undo step");
}
