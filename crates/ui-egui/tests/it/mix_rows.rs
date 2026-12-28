//! The inserts, sends and I/O of the mixer are sized to give the faders their room, and each window has an icon to the other.

use crate::mix_scrolling::mix;
use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, SoundApp};

fn press(h: &mut Harness<SoundApp>, pos: Pos2, pressed: bool) {
    h.event(Event::PointerMoved(pos));
    h.step();
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    h.step();
}

fn fader_h(h: &Harness<SoundApp>, n: usize) -> f32 {
    h.get_by_label(&format!("Channel {n} level")).rect().height()
}

#[test]
fn dragging_the_edge_of_a_section_gives_every_fader_its_room() {
    let mut h = mix(vec2(1000.0, 1400.0), 2);
    let before = fader_h(&h, 1);
    let first = h.get_by_label("Insert A for Channel 1").rect();
    let last = h.get_by_label("Insert E for Channel 1").rect();
    let edge = last.center_bottom() + vec2(0.0, 4.0);
    press(&mut h, edge, true);
    // To the foot of the second row.
    h.event(Event::PointerMoved(first.center_bottom() + vec2(0.0, 19.0)));
    h.run_steps(4);
    press(&mut h, first.center_bottom() + vec2(0.0, 19.0), false);
    h.run_steps(4);
    assert_eq!(h.state().ui.mix_rows.get("inserts_ae"), Some(&2));
    assert!(h.query_by_label("Insert C for Channel 1").is_none() && h.query_by_label("Insert B for Channel 2").is_some());
    assert!((fader_h(&h, 1) - before - 51.0).abs() < 1.5 && (fader_h(&h, 2) - before - 51.0).abs() < 1.5, "three rows of 17, on every strip");
}

#[test]
fn a_click_on_the_title_folds_a_section_and_opens_it_again() {
    let mut h = mix(vec2(1000.0, 1400.0), 1);
    let title = h.get_by_label("Insert A for Channel 1").rect().center_top() - vec2(0.0, 9.0);
    for rows in [Some(0), None] {
        press(&mut h, title, true);
        press(&mut h, title, false);
        h.run_steps(30);
        assert_eq!(h.state().ui.mix_rows.get("inserts_ae").copied(), rows);
    }
}

#[test]
fn one_button_makes_the_faders_tall_and_back() {
    let mut h = mix(vec2(1000.0, 1400.0), 1);
    let before = fader_h(&h, 1);
    h.get_by_label("Tall faders: inserts, sends and I/O fold to their titles").click();
    h.run_steps(5);
    assert!(fader_h(&h, 1) > before + 380.0, "{} {before}", fader_h(&h, 1));
    h.get_by_label("Shows inserts, sends and I/O again").click();
    h.run_steps(5);
    assert!((fader_h(&h, 1) - before).abs() < 1.0);
    assert!(h.state_mut().run("view.mix_rows", json!({"section": "eq", "rows": 1})).is_err());
    assert_eq!(h.state_mut().run("view.mix_rows", json!({"section": "io", "rows": 1})).unwrap()["rows"]["io"], json!(1));
}

#[test]
fn an_icon_goes_to_the_other_window_and_back() {
    let mut h = mix(vec2(1500.0, 900.0), 1);
    let name = |h: &Harness<SoundApp>, what: &str| h.query_all_by_label_contains(what).next().map(|n| n.rect().center());
    let at = name(&h, "Edit window (").expect("an icon in the mixer");
    press(&mut h, at, true);
    press(&mut h, at, false);
    h.run_steps(5);
    assert_eq!(h.state().ui.window, MainWindow::Edit);
    let at = name(&h, "Mix window (").expect("an icon in the Edit toolbar");
    press(&mut h, at, true);
    press(&mut h, at, false);
    h.run_steps(5);
    assert_eq!(h.state().ui.window, MainWindow::Mix);
}
