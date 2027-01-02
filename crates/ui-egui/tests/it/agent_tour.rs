//! The tour a person's agent gives (`ui.tour.*`): it points at elements by name, and only the card moves it on.

use crate::rebind_shortcuts::{agent_sends, demo, harness, press};
use egui::{Event, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use serde_json::{Value, json};
use soundcraft_ui_egui::{ControlRequest, SoundApp};
use std::sync::mpsc::Sender;

fn window() -> (Harness<'static, SoundApp>, Sender<ControlRequest>) {
    let (tx, rx) = std::sync::mpsc::channel();
    (harness(demo().with_control(rx)), tx)
}

fn shows(h: &mut Harness<'_, SoundApp>, tx: &Sender<ControlRequest>, target: &str, step: u64) -> Value {
    let params = json!({"target": target, "title": "A title", "text": "What it is for", "step": step, "steps": 3});
    agent_sends(h, tx, "ui.tour.show", params)
}

fn state(h: &mut Harness<'_, SoundApp>, tx: &Sender<ControlRequest>) -> Value {
    agent_sends(h, tx, "ui.tour.state", json!({}))["result"].clone()
}

fn click(h: &mut Harness<'_, SoundApp>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(4);
}

#[test]
fn clicking_what_the_tour_points_at_uses_it_and_leaves_the_step() {
    let (mut h, tx) = window();
    let shown = shows(&mut h, &tx, "Count Off", 1);
    assert_eq!(shown["ok"], true, "{shown}");
    let rect: Vec<f32> = shown["result"]["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect();
    let before = h.state().engine.session().edit.countoff;
    let at = egui::pos2((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0);
    for pressed in [true, false] {
        h.event(Event::PointerMoved(at));
        h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run_steps(3);
    assert_ne!(h.state().engine.session().edit.countoff, before, "the button worked");
    assert_eq!(state(&mut h, &tx), json!({"showing": true, "answer": null, "question": null, "tried": true}));
}

/// A menu opened from the element it points at is read and used as without a tour: the card makes room for it.
#[test]
fn the_card_makes_room_for_a_menu_the_person_opens() {
    let (mut h, tx) = window();
    let params = json!({"target": "Playlists", "near": "Pad track name", "title": "A title", "text": "What it is for"});
    let shown = agent_sends(&mut h, &tx, "ui.tour.show", params);
    let rect: Vec<f32> = shown["result"]["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect();
    let card = h.get_by_label("What it is for").rect().union(h.get_by_label("Next").rect());
    let at = egui::pos2((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0);
    for pressed in [true, false] {
        h.event(Event::PointerMoved(at));
        h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run_steps(4);
    assert!(egui::Popup::is_any_open(&h.ctx), "the menu is open");
    let menu = h.ctx.memory(|m| {
        let layers = m.areas().visible_layer_ids();
        let menus = layers.iter().filter(|layer| layer.order == egui::Order::Foreground).filter_map(|layer| m.area_rect(layer.id));
        menus.reduce(|a, b| a.union(b)).unwrap()
    });
    assert!(menu.intersects(card), "the card was in its way: {menu:?} {card:?}");
    let card = h.get_by_label("What it is for").rect().union(h.get_by_label("Next").rect());
    assert!(!menu.intersects(card), "{menu:?} {card:?}");
}

/// The card can be dragged away, and Move does the same for someone who can't drag.
#[test]
fn the_card_goes_where_it_is_dragged_and_where_move_puts_it() {
    let (mut h, tx) = window();
    shows(&mut h, &tx, "Count Off", 1);
    let place = |h: &Harness<'_, SoundApp>| h.get_by_label("A title").rect().min;
    let first = place(&h);
    click(&mut h, "Move");
    let second = place(&h);
    assert_ne!(first, second);

    // (beside the title, where the card has nothing to press)
    let from = h.get_by_label("A title").rect().right_center() + egui::vec2(40.0, 0.0);
    let by = egui::vec2(-120.0, 90.0);
    let button = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(from));
    h.event(button(from, true));
    h.step();
    for part in 1..=6 {
        h.event(Event::PointerMoved(from + by * (part as f32 / 6.0)));
        h.step();
    }
    h.event(button(from + by, false));
    h.run_steps(3);
    assert!((place(&h) - (second + by)).length() < 2.0, "{:?} {second:?}", place(&h));
    assert_eq!(state(&mut h, &tx)["answer"], Value::Null);
}

#[test]
fn the_card_answers_next_previous_done_and_stop() {
    let (mut h, tx) = window();
    shows(&mut h, &tx, "Count Off", 1);
    assert!(h.query_by_label("Previous").is_none(), "the first step has nothing before it");
    let said = "From your agent · 1 of 3. A title. What it is for";
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Status, said).is_some(), "a screen reader hears the step");
    click(&mut h, "Next");
    assert_eq!(state(&mut h, &tx)["answer"], "next");
    assert!(h.query_by_label("Waiting for your agent…").is_some());

    shows(&mut h, &tx, "Count Off", 2);
    click(&mut h, "Previous");
    assert_eq!(state(&mut h, &tx)["answer"], "previous");

    shows(&mut h, &tx, "Count Off", 3);
    click(&mut h, "Done");
    assert_eq!(state(&mut h, &tx), json!({"showing": false, "answer": "done", "question": null, "tried": false}));
    assert!(h.query_by_label("What it is for").is_none(), "the card is gone");

    shows(&mut h, &tx, "Count Off", 1);
    // (the card's own button: the transport has a Stop too)
    let stops: Vec<_> = h.query_all_by_label("Stop").collect();
    stops.last().unwrap().click();
    drop(stops);
    h.run_steps(4);
    assert_eq!(state(&mut h, &tx)["answer"], "stop");
}

#[test]
fn a_question_reaches_the_agent_that_waits_for_it() {
    let (mut h, tx) = window();
    shows(&mut h, &tx, "Count Off", 1);
    let (request, answered) = ControlRequest::new("ui.tour.state", json!({"wait": 30}));
    tx.send(request).unwrap();
    h.run_steps(4);
    assert!(answered.try_recv().is_err(), "it waits for the person");
    h.get_by_label("Ask about this…").focus();
    h.run_steps(2);
    h.event(Event::Text("How many bars?".into()));
    h.run_steps(2);
    press(&mut h, Modifiers::NONE, Key::Enter);
    let told = answered.try_recv().expect("answered at once")["result"].clone();
    assert_eq!((&told["answer"], &told["question"]), (&json!("question"), &json!("How many bars?")));
}

/// Someone who goes on from the keyboard does not have to look for the card again at every step.
#[test]
fn going_on_from_the_keyboard_keeps_the_focus_on_the_card() {
    let (mut h, tx) = window();
    shows(&mut h, &tx, "Count Off", 1);
    h.get_by_label("Next").focus();
    h.run_steps(2);
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert_eq!(state(&mut h, &tx)["answer"], "next");
    shows(&mut h, &tx, "Count Off", 2);
    assert!(h.get_by_label("Next").is_focused());
}

#[test]
fn a_tour_points_only_at_what_is_on_screen_and_not_at_its_own_card() {
    let (mut h, tx) = window();
    let missing = shows(&mut h, &tx, "No such thing", 1);
    assert!(missing["error"].as_str().unwrap().contains("No such thing"), "{missing}");
    assert_eq!(state(&mut h, &tx)["showing"], false);

    shows(&mut h, &tx, "Count Off", 2);
    let named = |v: Value| v["result"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let all = named(agent_sends(&mut h, &tx, "ui.tour.targets", json!({})));
    assert!(all.iter().any(|name| name.starts_with("Count Off")));
    for own in ["What it is for", "Previous", "Ask about this…", "Move"] {
        assert!(!all.iter().any(|name| name == own), "{own} is the card's");
    }
    assert!(named(agent_sends(&mut h, &tx, "ui.tour.targets", json!({"filter": "no such thing"}))).is_empty());
}
