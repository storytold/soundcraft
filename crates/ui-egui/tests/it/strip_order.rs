//! The mixer's strips are put in order by dragging them, by any part that is no control.

use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

fn mixer() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"rows": [{"name": "A"}, {"name": "B"}, {"name": "C"}, {"name": "Main", "kind": "master"}]})).unwrap();
    // New tracks are all selected, which takes none of them along.
    assert_eq!(app.engine.session().edit.selected_tracks.len(), 4);
    app.run("window.mix", json!({})).unwrap();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

fn order(h: &Harness<'_, SoundApp>) -> Vec<String> {
    h.state().engine.session().tracks.iter().map(|t| t.name.clone()).collect()
}

/// Presses at `from`, waits `steps` frames, moves to `to` and lets go.
fn drag(h: &mut Harness<'_, SoundApp>, from: Pos2, to: Pos2, steps: usize) {
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    h.event(button(from, true));
    h.run_steps(1 + steps);
    for k in 1..=4 {
        h.event(Event::PointerMoved(from + (to - from) * (k as f32 / 4.0)));
        h.run_steps(1);
    }
    h.event(button(to, false));
    h.run_steps(3);
}

fn plate(h: &Harness<'_, SoundApp>, name: &str) -> egui::Rect {
    h.get_by_label(&format!("{name} track name")).rect()
}

#[test]
fn a_strip_dragged_by_its_name_goes_where_it_is_let_go_and_the_master_stays_last() {
    let mut h = mixer();
    let (a, c) = (plate(&h, "A"), plate(&h, "C"));
    drag(&mut h, a.center(), c.right_center(), 0);
    assert_eq!(order(&h), ["B", "C", "A", "Main"]);
    let (c, b) = (plate(&h, "C"), plate(&h, "B"));
    drag(&mut h, c.center(), b.left_center(), 0);
    assert_eq!(order(&h), ["C", "B", "A", "Main"]);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(order(&h), ["B", "C", "A", "Main"]);
}

#[test]
fn a_strip_held_beside_its_controls_moves_and_its_fader_does_not() {
    let mut h = mixer();
    let (a, b) = (plate(&h, "A"), plate(&h, "B"));
    // Just over the name: the kind of the track, which is no control.
    let blank = egui::pos2(a.center().x, a.top() - 6.0);
    drag(&mut h, blank, b.right_center(), 4);
    assert_eq!(order(&h), ["B", "A", "C", "Main"]);
    // Drawn away at once, and back.
    let (a, b) = (plate(&h, "A"), plate(&h, "B"));
    drag(&mut h, egui::pos2(a.center().x, a.top() - 6.0), b.left_center(), 0);
    assert_eq!(order(&h), ["A", "B", "C", "Main"]);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    let fader = h.get_by_role_and_label(egui::accesskit::Role::Slider, "A level").rect();
    let to = plate(&h, "C").right_center();
    drag(&mut h, fader.center(), to, 4);
    assert_eq!(order(&h), ["B", "A", "C", "Main"]);
}
