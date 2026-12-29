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
    assert_eq!(h.state().ui.mix_rows.get("inserts"), Some(&2));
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
        assert_eq!(h.state().ui.mix_rows.get("inserts").copied(), rows);
    }
}

#[test]
fn one_button_makes_the_faders_tall_and_back() {
    let mut h = mix(vec2(1000.0, 1400.0), 1);
    let before = fader_h(&h, 1);
    h.get_by_label("Tall faders: inserts, sends and I/O fold to their titles").click();
    h.run_steps(5);
    assert!(fader_h(&h, 1) > before + 200.0, "{} {before}", fader_h(&h, 1));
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

/// One section for all the inserts and one for the sends: they show what is in use and some free slots, and what an older
/// session's settings called by halves is theirs.
#[test]
fn a_section_grows_to_the_plugins_put_in_it() {
    let mut h = mix(vec2(1000.0, 1400.0), 2);
    let slots = |h: &Harness<SoundApp>, what: &str| {
        ('A'..='J').filter(|k| h.query_all_by_label_contains(&format!("{what} {k} for Channel 2")).count() > 0).count()
    };
    assert_eq!((slots(&h, "Insert"), slots(&h, "Send")), (5, 5));
    let track = h.state().engine.session().tracks[0].id.0;
    h.state_mut().run("mix.insert", json!({"track": track, "plugin": "gain", "slot": "g"})).unwrap();
    h.run_steps(4);
    assert_eq!(slots(&h, "Insert"), 7, "on every strip");
    // Given two rows, it opens to where the next one goes.
    h.state_mut().run("view.mix_rows", json!({"section": "inserts", "rows": 2})).unwrap();
    h.state_mut().run("mix.insert", json!({"track": track, "plugin": "gain", "slot": "d"})).unwrap();
    h.run_steps(4);
    assert_eq!(slots(&h, "Insert"), 4);
    h.state_mut().run("view.mix_rows", json!({"section": "sends", "rows": 10})).unwrap();
    h.state_mut().ui.mix_views = ["inserts_ae", "inserts_fj", "io", "sends_fj"].map(String::from).to_vec();
    h.run_steps(4);
    assert_eq!(h.state().ui.mix_views, ["inserts", "io", "sends"]);
    assert_eq!(slots(&h, "Send"), 10);
}

/// The Master stays at the window's edge when the strips go on past it, and its fader is there to take hold of.
#[test]
fn the_master_is_always_in_view_and_the_app_makes_one() {
    let mut h = mix(vec2(1000.0, 1200.0), 14);
    assert!(h.query_by_label("Master 1 level").is_none());
    h.state_mut().keep_master = true;
    h.run_steps(4);
    assert!(!h.state().engine.is_dirty() || h.state().engine.session().tracks.len() == 15);
    let at = h.get_by_label("Master 1 level").rect();
    assert!(at.max.x <= 1000.0 && at.min.x > 880.0, "{at:?}");
    let first = h.get_by_label("Channel 1 level").rect();
    crate::mix_scrolling::wheel(&mut h, first.center(), vec2(-600.0, 0.0));
    assert!(h.get_by_label("Channel 1 level").rect().min.x < first.min.x - 100.0);
    assert_eq!(h.get_by_label("Master 1 level").rect(), at);
    // New tracks go before it, and one taken away comes back.
    h.state_mut().run("track.new", json!({"name": "Late"})).unwrap();
    h.run_steps(3);
    let main = h.state().engine.session().tracks.last().unwrap().id.0;
    h.state_mut().run("track.delete", json!({"tracks": [main]})).unwrap();
    h.run_steps(3);
    let kinds: Vec<_> = h.state().engine.session().tracks.iter().map(|t| t.kind).collect();
    assert_eq!(kinds.iter().filter(|k| **k == soundcraft_model::TrackKind::Master).count(), 1);
    assert_eq!(kinds.last(), Some(&soundcraft_model::TrackKind::Master));
}

/// A right-click anywhere on a strip that isn't a control has the menu of the selected tracks.
#[test]
fn a_right_click_on_a_strip_opens_the_menu_of_its_track() {
    let mut h = mix(vec2(1000.0, 1200.0), 2);
    let at = h.get_by_label("Channel 1 level").rect().center();
    for pressed in [true, false] {
        h.event(Event::PointerMoved(at));
        h.step();
        h.event(Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run_steps(3);
    assert!(h.query_by_label("Duplicate...").is_some() && h.query_by_label("Track Color...").is_some());
}
