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
    let was = card(&h);
    press_shown(&mut h, &shown);
    assert!(egui::Popup::is_any_open(&h.ctx), "the menu is open");
    let menu = h.ctx.memory(|m| {
        let layers = m.areas().visible_layer_ids();
        let menus = layers.iter().filter(|layer| layer.order == egui::Order::Foreground).filter_map(|layer| m.area_rect(layer.id));
        menus.reduce(|a, b| a.union(b)).unwrap()
    });
    assert!(menu.intersects(was), "the card was in its way: {menu:?} {was:?}");
    assert!(!menu.intersects(card(&h)), "{menu:?} {:?}", card(&h));
}

/// Presses the middle of what `shown` says it points at.
fn press_shown(h: &mut Harness<'_, SoundApp>, shown: &Value) {
    let rect: Vec<f32> = shown["result"]["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect();
    let at = egui::pos2((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0);
    for pressed in [true, false] {
        h.event(Event::PointerMoved(at));
        h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run_steps(4);
}

fn card(h: &Harness<'_, SoundApp>) -> egui::Rect {
    h.get_by_label("What it is for").rect().union(h.get_by_label("Next").rect())
}

/// A card the person dragged makes room for a menu too, and goes back to where they put it.
#[test]
fn a_dragged_card_makes_room_for_a_menu_and_comes_back() {
    let (mut h, tx) = window();
    let params = json!({"target": "Playlists", "near": "Pad track name", "title": "A title", "text": "What it is for"});
    let shown = agent_sends(&mut h, &tx, "ui.tour.show", params);
    // (a little to the side: still where the menu opens)
    let from = h.get_by_label("A title").rect().right_center() + egui::vec2(40.0, 0.0);
    let button = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(from));
    h.event(button(from, true));
    h.step();
    for part in 1..=4 {
        h.event(Event::PointerMoved(from + egui::vec2(5.0 * part as f32, 0.0)));
        h.step();
    }
    h.event(button(from + egui::vec2(20.0, 0.0), false));
    h.run_steps(3);
    let put = card(&h);
    press_shown(&mut h, &shown);
    let menus = |h: &Harness<'_, SoundApp>| {
        h.ctx.memory(|m| {
            let layers = m.areas().visible_layer_ids();
            let menus = layers.iter().filter(|layer| layer.order == egui::Order::Foreground).filter_map(|layer| m.area_rect(layer.id));
            menus.reduce(|a, b| a.union(b)).unwrap()
        })
    };
    assert!(menus(&h).intersects(put), "the card was in its way");
    assert!(!menus(&h).intersects(card(&h)));
    press(&mut h, Modifiers::NONE, Key::Escape);
    h.run_steps(4);
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert_eq!(card(&h).min, put.min);
}

/// Stop holds, also when the agent is already on its way with the next step.
#[test]
fn a_step_sent_after_stop_does_not_bring_the_tour_back() {
    let (mut h, tx) = window();
    let stop = |h: &mut Harness<'_, SoundApp>| {
        let stops: Vec<_> = h.query_all_by_label("Stop").collect();
        stops.last().unwrap().click();
        drop(stops);
        h.run_steps(1);
    };
    shows(&mut h, &tx, "Count Off", 1);
    click(&mut h, "Next");
    assert_eq!(state(&mut h, &tx)["answer"], "next");
    stop(&mut h);
    h.run_steps(3);
    let refused = shows(&mut h, &tx, "Count Off", 2);
    assert!(refused["error"].as_str().unwrap().contains("stopped"), "{refused}");
    assert_eq!(state(&mut h, &tx)["showing"], false);

    // Told of it, the agent can start again when it is asked to.
    assert_eq!(shows(&mut h, &tx, "Count Off", 1)["ok"], true);
    // One that waits for the window to be drawn is refused too.
    let (request, answered) = ControlRequest::new("ui.tour.show", json!({"target": "Count Off"}));
    tx.send(request).unwrap();
    stop(&mut h);
    h.run_steps(8);
    let told = answered.try_recv().expect("answered");
    assert!(told["error"].as_str().unwrap().contains("stopped"), "{told}");
    assert_eq!(state(&mut h, &tx)["showing"], false);
}

/// With its track scrolled away, a step doesn't go on about the same button of another track.
#[test]
fn a_step_stays_with_the_control_it_found() {
    let (mut h, tx) = window();
    let params = json!({"target": "Playlists", "near": "Kick track name", "text": "What it is for"});
    assert_eq!(agent_sends(&mut h, &tx, "ui.tour.show", params)["ok"], true);
    assert!(h.query_by_label("It isn't on screen right now.").is_none());
    h.state_mut().run("track.hide", json!({"tracks": ["Kick"], "hidden": true})).unwrap();
    h.run_steps(6);
    assert!(h.query_by_label("It isn't on screen right now.").is_some());
}

/// A dialog opened during a step is not dimmed, nor is the card in its way.
#[test]
fn the_card_makes_room_for_a_dialog_that_opens() {
    let (mut h, tx) = window();
    shows(&mut h, &tx, "Count Off", 1);
    // (the part over the element: as wide as the window, but not all of it)
    let dims = |h: &Harness<'_, SoundApp>| {
        let all = h.ctx.content_rect();
        let dim = |r: &egui::epaint::RectShape| {
            r.fill == egui::Color32::from_black_alpha(150) && r.rect.width() == all.width() && r.rect.height() < all.height()
        };
        h.output().shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Rect(r) if dim(r))).count()
    };
    assert_eq!(dims(&h), 2, "above it and below it");
    let opened = agent_sends(&mut h, &tx, "ui.menu.invoke", json!({"id": "file.bounce_mix"}));
    assert_eq!(opened["ok"], true, "{opened}");
    h.run_steps(6);
    assert_eq!(dims(&h), 0);
    let dialog = h.get_by_label("Bounce").rect();
    assert!(!dialog.intersects(card(&h)), "{dialog:?} {:?}", card(&h));
}

/// Of a control that a scroll area hides in part, only the part in sight is pointed at.
#[test]
fn a_control_half_scrolled_away_is_pointed_at_where_it_shows() {
    let (mut h, tx) = window();
    let mut cut = 0;
    // (a track's name is at the edge of the tracks at one of these)
    for height in (600..690).step_by(6) {
        h.set_size(egui::vec2(1200.0, height as f32));
        h.run_steps(2);
        let listed = agent_sends(&mut h, &tx, "ui.tour.targets", json!({"filter": "track name"}));
        for e in listed["result"].as_array().unwrap() {
            let whole = h.get_by_label(e["name"].as_str().unwrap()).rect();
            let bottom = e["rect"][3].as_f64().unwrap() as f32;
            assert!(bottom <= whole.max.y + 1.0, "{e} {whole:?}");
            cut += usize::from(bottom < whole.max.y - 1.0);
        }
    }
    assert!(cut > 0);
}

/// However long the text, the buttons are on screen and the text begins on it.
#[test]
fn a_long_text_scrolls_and_leaves_the_buttons_on_screen() {
    let (mut h, tx) = window();
    h.set_size(egui::vec2(960.0, 600.0));
    h.run_steps(3);
    let text = "A line\n".repeat(80);
    let shown = agent_sends(&mut h, &tx, "ui.tour.show", json!({"target": "Kick track name", "title": "A title", "text": text}));
    assert_eq!(shown["ok"], true, "{shown}");
    h.run_steps(4);
    for _ in 0..8 {
        for label in ["A title", "Next", "Move"] {
            let rect = h.get_by_label(label).rect();
            assert!(h.ctx.content_rect().contains_rect(rect), "{label}: {rect:?}");
        }
        click(&mut h, "Move");
    }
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
