//! The guitar rig's window: its cards, their lights, the knobs of the chosen one and the menus that add to the chain.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_dsp::plugins::guitar::ID;
use soundcraft_dsp::plugins::guitar::rig::Rig;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let track = app.run("track.new", json!({"name": "Strings", "kind": "audio"})).unwrap()["tracks"][0].clone();
    app.run("mix.insert", json!({"track": track, "slot": 0, "plugin": ID})).unwrap();
    app.run("window.plugin", json!({"track": track, "slot": 0})).unwrap();
    app.ui.window = MainWindow::Edit;
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1500.0, 1000.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(8);
    h
}

fn rig(h: &Harness<'_, SoundApp>) -> Rig {
    let s = h.state().engine.session();
    let ins = s.tracks[0].mixer.inserts[0].as_ref().unwrap();
    Rig::of_state(ins.state_bytes().as_deref())
}

fn names(h: &Harness<'_, SoundApp>) -> Vec<&'static str> {
    rig(h).nodes.iter().map(|n| n.effect().unwrap().name.as_str()).collect()
}

fn button(h: &mut Harness<'_, SoundApp>, pos: Pos2, pressed: bool) {
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

fn click(h: &mut Harness<'_, SoundApp>, role: Role, name: &str) {
    let pos = h.get_by_role_and_label(role, name).rect().center();
    h.hover_at(pos);
    h.run_steps(1);
    button(h, pos, true);
    button(h, pos, false);
    h.run_steps(4);
}

fn drag(h: &mut Harness<'_, SoundApp>, from: Pos2, to: Pos2) {
    h.hover_at(from);
    h.run_steps(1);
    button(h, from, true);
    for k in 1..=8 {
        h.hover_at(from + (to - from) * k as f32 / 8.0);
        h.run_steps(1);
    }
    button(h, to, false);
    h.run_steps(4);
}

#[test]
fn cards_are_switched_and_dragged_to_another_place() {
    let mut h = harness();
    assert_eq!(names(&h)[..3], ["Noise Gate", "Overdrive", "Heavy American"]);
    assert!(!rig(&h).nodes[1].on);
    click(&mut h, Role::CheckBox, "Overdrive, on or off");
    assert!(rig(&h).nodes[1].on);
    let card = |h: &Harness<'_, SoundApp>, name: &str| h.get_by_role_and_label(Role::Button, name).rect().center() - vec2(0.0, 30.0);
    let (from, to) = (card(&h, "Noise Gate"), card(&h, "Heavy American"));
    drag(&mut h, from, to);
    assert_eq!(names(&h)[..3], ["Overdrive", "Heavy American", "Noise Gate"]);
    assert!(h.state_mut().engine.undo());
    assert_eq!(names(&h)[..3], ["Noise Gate", "Overdrive", "Heavy American"]);
}

#[test]
fn a_card_shows_its_knobs_and_they_turn() {
    let mut h = harness();
    assert!(h.query_by_role_and_label(Role::Slider, "Contour").is_some(), "the amplifier is on show at first");
    let pos = h.get_by_role_and_label(Role::Slider, "Contour").rect().center();
    let was = rig(&h).nodes[2].value("contour");
    drag(&mut h, pos, pos - vec2(0.0, 60.0));
    let now = rig(&h).nodes[2].value("contour");
    assert!(now > was + 0.2, "{was} to {now}");
    assert!(h.state_mut().engine.undo());
    assert_eq!(rig(&h).nodes[2].value("contour"), was, "one turn is one step");
    let pos = h.get_by_role_and_label(Role::Button, "Noise Gate").rect().center() - vec2(0.0, 30.0);
    h.hover_at(pos);
    button(&mut h, pos, true);
    button(&mut h, pos, false);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Slider, "Threshold").is_some());
    assert!(h.query_by_role_and_label(Role::Slider, "Contour").is_none());
}

#[test]
fn effects_are_added_from_the_menu_and_removed_with_a_key() {
    let mut h = harness();
    let had = names(&h).len();
    click(&mut h, Role::Button, "Add an Effect");
    click(&mut h, Role::Button, "modulation");
    h.run_steps(6);
    click(&mut h, Role::Button, "Tremolo");
    assert_eq!((names(&h).len(), names(&h).last().copied()), (had + 1, Some("Tremolo")));
    h.get_by_role_and_label(Role::Button, "Tremolo").focus();
    h.run_steps(2);
    h.event(Event::Key { key: Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
    assert_eq!(names(&h).len(), had);
}

#[test]
fn the_tuner_takes_the_place_of_the_knobs() {
    let mut h = harness();
    let tuner = h.get_by_label("Tuner").rect().center();
    h.hover_at(tuner);
    button(&mut h, tuner, true);
    button(&mut h, tuner, false);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Slider, "Contour").is_none());
}
