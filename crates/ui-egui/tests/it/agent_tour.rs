//! The tour a person's agent gives (`ui.tour.*`): it points at elements by name, and only the card moves it on.

use crate::rebind_shortcuts::{agent_sends, demo, harness, press};
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use serde_json::{Value, json};
use soundcraft_ui_egui::dialogs::Dialog;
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

/// What is up over the window, each with all of its place: the card is the one in the tooltips' order.
fn areas(h: &Harness<'_, SoundApp>) -> Vec<(egui::LayerId, egui::Rect)> {
    h.ctx.memory(|m| {
        let layers = m.areas().visible_layer_ids().into_iter().filter(|layer| layer.order > egui::Order::Background);
        layers.filter_map(|layer| Some((layer, m.area_rect(layer.id)?))).collect()
    })
}

/// Nor does it move on to another track's when no other was in sight as it began.
#[test]
fn a_step_does_not_move_on_to_a_namesake_that_comes_into_sight() {
    let (mut h, tx) = window();
    let hide = |h: &mut Harness<'_, SoundApp>, track: &str, hidden: bool| {
        h.state_mut().run("track.hide", json!({"tracks": [track], "hidden": hidden})).unwrap();
        h.run_steps(6);
    };
    for track in ["Snare", "Hats", "Bass", "Pad", "Keys", "Lead", "Verb", "Master 1"] {
        hide(&mut h, track, true);
    }
    let listed = agent_sends(&mut h, &tx, "ui.tour.targets", json!({"filter": "Playlists"}));
    assert_eq!(listed["result"].as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(agent_sends(&mut h, &tx, "ui.tour.show", json!({"target": "Playlists", "text": "What it is for"}))["ok"], true);
    hide(&mut h, "Snare", false);
    assert!(h.query_by_label("It isn't on screen right now.").is_none(), "its own is still there");
    hide(&mut h, "Kick", true);
    assert!(h.query_by_label("It isn't on screen right now.").is_some());
}

/// Yet it keeps hold of its control while the window changes around it.
#[test]
fn a_step_keeps_its_control_while_the_window_changes() {
    let (mut h, tx) = window();
    assert_eq!(shows(&mut h, &tx, "Count Off", 1)["ok"], true);
    let gone = |h: &Harness<'_, SoundApp>| {
        assert!(h.query_by_role_and_label(Role::Group, "Tour").is_some());
        h.query_by_label("It isn't on screen right now.").is_some()
    };
    h.state_mut().run("track.new", json!({"name": "New", "kind": "audio"})).unwrap();
    h.run_steps(6);
    assert!(!gone(&h), "a new track");
    agent_sends(&mut h, &tx, "ui.menu.invoke", json!({"id": "file.bounce_mix"}));
    h.run_steps(6);
    assert!(!gone(&h), "a dialog");
    press(&mut h, Modifiers::NONE, Key::Escape);
    h.run_steps(6);
    assert!(!gone(&h), "the dialog closed");
    h.set_size(egui::vec2(1500.0, 800.0));
    h.run_steps(6);
    assert!(!gone(&h), "another size");
}

/// Bounce says above its buttons when the file exists already. Cancel is the same button after that, but Replace is not
/// Bounce: an Enter meant for that one must not replace a file.
#[test]
fn a_step_keeps_cancel_when_bounce_warns_of_a_file_that_exists() {
    let dir = tempfile::tempdir().unwrap();
    let (fresh, taken) = (dir.path().join("Fresh.wav"), dir.path().join("Taken.wav"));
    std::fs::write(&taken, b"old mix").unwrap();
    let (mut h, tx) = window();
    let goes_to = |h: &mut Harness<'_, SoundApp>, to: &std::path::Path| {
        let Some(Dialog::Bounce { path, .. }) = &mut h.state_mut().dialogs.open else { panic!("Bounce is not open") };
        *path = to.to_string_lossy().into_owned();
        h.run_steps(6);
    };
    agent_sends(&mut h, &tx, "ui.menu.invoke", json!({"id": "file.bounce_mix"}));
    goes_to(&mut h, &fresh);
    assert_eq!(shows(&mut h, &tx, "Cancel", 1)["ok"], true);
    for (to, button) in [(&taken, "Replace"), (&fresh, "Bounce"), (&taken, "Replace")] {
        goes_to(&mut h, to);
        assert!(h.query_by_role_and_label(Role::Button, button).is_some());
        assert!(h.query_by_role_and_label(Role::Group, "Tour").is_some(), "{button}");
        assert!(h.query_by_label("It isn't on screen right now.").is_none(), "{button}");
    }
    goes_to(&mut h, &fresh);
    h.get_by_role_and_label(Role::Button, "Bounce").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Bounce").is_focused());
    goes_to(&mut h, &taken);
    assert!(!h.get_by_role_and_label(Role::Button, "Replace").is_focused());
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
    let areas = areas(&h);
    let (dialogs, card): (Vec<_>, Vec<_>) = areas.iter().partition(|(layer, _)| layer.order != egui::Order::Tooltip);
    assert!(!dialogs.is_empty() && card.len() == 1, "{areas:?}");
    assert!(dialogs.iter().all(|(_, rect)| !rect.intersects(card[0].1)), "{areas:?}");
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
    // It scrolls by keyboard too, and no further than its end.
    let title = |h: &Harness<'_, SoundApp>| h.get_by_label("A title").rect().min.y;
    h.get_by_label("The text of this step").focus();
    h.run_steps(2);
    let top = title(&h);
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    h.run_steps(3);
    let line = title(&h);
    assert!(line < top, "{line} {top}");
    for _ in 0..20 {
        press(&mut h, Modifiers::NONE, Key::PageDown);
    }
    h.run_steps(3);
    let end = title(&h);
    press(&mut h, Modifiers::NONE, Key::PageDown);
    h.run_steps(3);
    assert!(end < line && title(&h) == end);
    for _ in 0..25 {
        press(&mut h, Modifiers::NONE, Key::PageUp);
    }
    h.run_steps(3);
    assert_eq!(title(&h), top);
}

/// The window's own menus, which are no egui popups, are not dimmed or covered either.
#[test]
fn the_card_makes_room_for_a_menu_of_the_windows_own_bar() {
    let (tx, rx) = std::sync::mpsc::channel();
    let app = demo().with_control(rx);
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless_linux)
        .with_size(egui::vec2(1400.0, 900.0))
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let shown = agent_sends(&mut h, &tx, "ui.tour.show", json!({"target": "Track", "role": "MenuItem", "text": "What it is for"}));
    assert_eq!(shown["ok"], true, "{shown}");
    let was = card(&h);
    let rect: Vec<f32> = shown["result"]["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect();
    let at = egui::pos2((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0);
    let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    for event in [Event::PointerMoved(at), button(true), button(false)] {
        h.input_mut().events.push(event);
        // (any request runs frames in the host's order)
        state(&mut h, &tx);
    }
    let row = h.get_by_label("Group...").rect();
    let areas = areas(&h);
    assert!(was.intersects(row) || was.y_range().intersects(row.y_range()), "{was:?} {row:?}");
    let (menus, card): (Vec<_>, Vec<_>) = areas.iter().partition(|(layer, _)| layer.order != egui::Order::Tooltip);
    assert!(menus.iter().any(|(_, rect)| rect.contains_rect(row)), "{areas:?} {row:?}");
    assert_eq!(card.len(), 1, "{areas:?}");
    assert!(card.iter().all(|(_, rect)| menus.iter().all(|(_, menu)| !menu.intersects(*rect))), "{areas:?}");
    let dimmed = h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == egui::Color32::from_black_alpha(150) && r.rect.width() == 1400.0 && r.rect.height() < 900.0));
    assert!(!dimmed);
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

/// Types in the comments of Keys, in the Mix window.
fn types_a_comment(h: &mut Harness<'_, SoundApp>) {
    h.get_by_label("Comments for Keys").focus();
    h.run_steps(2);
    h.event(Event::Text("wet".into()));
    h.run_steps(2);
}

/// Who pressed Next or Done from the keyboard and went on to type somewhere else keeps typing there.
#[test]
fn a_step_does_not_take_the_keyboard_from_a_field_of_the_window() {
    for (step, button) in [(1, "Next"), (3, "Done")] {
        let (mut h, tx) = window();
        h.state_mut().run("window.mix", json!({})).unwrap();
        h.state_mut().run("view.mix_section", json!({"section": "comments"})).unwrap();
        h.run_steps(4);
        shows(&mut h, &tx, "Kick track name", step);
        h.get_by_label(button).focus();
        h.run_steps(2);
        press(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(state(&mut h, &tx)["answer"], button.to_lowercase());
        types_a_comment(&mut h);
        assert_eq!(shows(&mut h, &tx, "Kick track name", 2)["ok"], true);
        assert!(h.get_by_label("Comments for Keys").is_focused(), "after {button}");
    }
}

/// Done ends the tour: the first step of the next one leaves the keyboard alone.
#[test]
fn a_new_tour_does_not_take_the_focus() {
    let (mut h, tx) = window();
    shows(&mut h, &tx, "Count Off", 3);
    h.get_by_label("Done").focus();
    h.run_steps(2);
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert_eq!(state(&mut h, &tx)["answer"], "done");
    shows(&mut h, &tx, "Count Off", 1);
    assert!(!h.get_by_label("Next").is_focused());
}

/// Enter in the question asks it, and is not OK in a dialog that is open beside the card.
#[test]
fn a_question_asked_beside_a_dialog_leaves_the_dialog_open() {
    let (mut h, tx) = window();
    shows(&mut h, &tx, "Count Off", 1);
    agent_sends(&mut h, &tx, "ui.menu.invoke", json!({"id": "track.new"}));
    h.run_steps(6);
    let tracks = h.state().engine.session().tracks.len();
    h.get_by_label("Ask about this…").focus();
    h.run_steps(2);
    h.event(Event::Text("How many?".into()));
    h.run_steps(2);
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert_eq!(h.state().engine.session().tracks.len(), tracks);
    assert!(h.state().dialogs.open.is_some());
    assert_eq!(state(&mut h, &tx)["question"], "How many?");
}

/// The element can go out of sight while someone types a question about it.
#[test]
fn a_question_half_typed_keeps_the_keyboard_when_the_element_goes() {
    let (mut h, tx) = window();
    shows(&mut h, &tx, "Kick track name", 1);
    h.get_by_label("Ask about this…").focus();
    h.run_steps(2);
    h.event(Event::Text("Why".into()));
    h.run_steps(2);
    h.state_mut().run("track.hide", json!({"tracks": ["Kick"], "hidden": true})).unwrap();
    h.run_steps(4);
    assert!(h.query_by_label("It isn't on screen right now.").is_some());
    assert!(h.get_by_label("Ask about this…").is_focused());
    press(&mut h, Modifiers::NONE, Key::Space);
    assert!(!h.state().is_playing(), "the space is the question's");
}

/// A Stop pressed while the agent had given up waiting is still to be told.
#[test]
fn a_stop_that_reached_nobody_holds() {
    let (mut h, tx) = window();
    shows(&mut h, &tx, "Count Off", 1);
    let (request, answered) = ControlRequest::new("ui.tour.state", json!({"wait": 30}));
    tx.send(request).unwrap();
    h.run_steps(4);
    drop(answered);
    let stops: Vec<_> = h.query_all_by_label("Stop").collect();
    stops.last().unwrap().click();
    drop(stops);
    h.run_steps(4);
    let refused = shows(&mut h, &tx, "Count Off", 2);
    assert!(refused["error"].as_str().unwrap_or_default().contains("stopped"), "{refused}");
}

/// Of several with one name, the step doesn't guess when nothing is called `near`.
#[test]
fn a_near_that_is_not_there_is_an_error() {
    let (mut h, tx) = window();
    let refused = agent_sends(&mut h, &tx, "ui.tour.show", json!({"target": "Playlists", "near": "Pda track name", "text": "What it is for"}));
    assert!(refused["error"].as_str().unwrap_or_default().contains("Pda track name"), "{refused}");
}

/// A click in a dialog that lies over the element is not the person trying the element.
#[test]
fn a_click_in_a_dialog_over_the_element_is_no_try() {
    let (mut h, tx) = window();
    let shown = agent_sends(&mut h, &tx, "ui.tour.show", json!({"target": "Snare, Audio, Start: 5|", "text": "What it is for"}));
    assert_eq!(shown["ok"], true, "{shown}");
    agent_sends(&mut h, &tx, "ui.menu.invoke", json!({"id": "track.new"}));
    h.run_steps(6);
    press_shown(&mut h, &shown);
    assert!(h.state().dialogs.open.is_some(), "the click was in the dialog");
    assert_eq!(state(&mut h, &tx)["tried"], false);
}

/// With a track above it deleted, a row of the Tracks list is still the row of its track.
#[test]
fn a_step_stays_with_its_row_of_the_tracks_list() {
    let (mut h, tx) = window();
    let snare = |h: &Harness<'_, SoundApp>| {
        let rows = h.query_all_by_role_and_label(Role::Button, "Snare").map(|n| n.rect());
        rows.min_by(|a, b| a.min.x.total_cmp(&b.min.x)).unwrap()
    };
    let shown =
        agent_sends(&mut h, &tx, "ui.tour.show", json!({"target": "Snare", "role": "Button", "near": "Show Snare", "text": "What it is for"}));
    assert_eq!(shown["ok"], true, "{shown}");
    let was = snare(&h);
    h.state_mut().run("track.delete", json!({"tracks": ["Kick"]})).unwrap();
    h.run_steps(6);
    let now = snare(&h);
    assert!(now.min.y < was.min.y, "{was:?} {now:?}");
    // (the frame around the element: the same place the dimmed parts leave open)
    let frame = now.expand(5.0);
    let framed = |r: &egui::epaint::RectShape| r.stroke.width == 2.5 && (r.rect.center().y - frame.center().y).abs() < 1.0;
    assert!(h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if framed(r))));
}

/// With the Mix in a window of its own, the main window goes on showing Edit, whichever of the two was chosen last.
#[test]
fn a_step_stays_while_the_mix_opens_in_its_own_window() {
    let (mut h, tx) = window();
    h.state_mut().ui.mix_separate = true;
    h.run_steps(4);
    assert_eq!(shows(&mut h, &tx, "Count Off", 1)["ok"], true);
    for id in ["window.mix", "window.edit"] {
        h.state_mut().run(id, json!({})).unwrap();
        h.run_steps(4);
        assert!(h.query_by_label("Back to the Edit window").is_none() && h.query_by_label("Back to the Mix window").is_none(), "{id}");
        assert!(h.query_by_role_and_label(Role::Group, "Tour").is_some(), "{id}");
        assert!(h.query_by_label("It isn't on screen right now.").is_none(), "{id}");
    }
}

/// The card has a name of its own in the accessibility tree, and is no part of what can be pointed at.
#[test]
fn the_card_is_a_group_named_tour() {
    let (mut h, tx) = window();
    shows(&mut h, &tx, "Count Off", 1);
    assert!(h.query_by_role_and_label(Role::Group, "Tour").is_some());
    let listed = agent_sends(&mut h, &tx, "ui.tour.targets", json!({"filter": "tour"}));
    assert_eq!(listed["result"], json!([]));
}

fn seconds_pass(h: &mut Harness<'_, SoundApp>, seconds: u64) {
    h.state_mut().advance_test_clock(std::time::Duration::from_secs(seconds));
    h.run_steps(4);
}

const NOT_ANSWERING: &str = "Your agent isn't answering. Ask it in your conversation to go on with the tour. What you chose here is kept for it.";
const NOT_LISTENING: &str = "Your agent isn't listening right now. You can ask your question in your conversation with it.";

/// Without an agent that listens there is nobody to ask: the field goes, and comes back with the agent.
#[test]
fn the_question_goes_when_the_agent_stops_listening() {
    let (mut h, tx) = window();
    seconds_pass(&mut h, 0);
    shows(&mut h, &tx, "Count Off", 1);
    let asks = |h: &Harness<'_, SoundApp>| (h.query_by_label("Ask about this…").is_some(), h.query_by_label(NOT_LISTENING).is_some());
    seconds_pass(&mut h, 15);
    assert_eq!(asks(&h), (true, false));
    h.get_by_label("Next").focus();
    h.run_steps(2);
    seconds_pass(&mut h, 10);
    assert_eq!(asks(&h), (false, true));
    assert!(h.get_by_label("Next").is_focused(), "the keyboard stays where it was");

    // One that waits is there, however long the person takes.
    let (request, answered) = ControlRequest::new("ui.tour.state", json!({"wait": 45}));
    tx.send(request).unwrap();
    h.run_steps(4);
    assert_eq!(asks(&h), (true, false));
    seconds_pass(&mut h, 40);
    assert_eq!(asks(&h), (true, false));
    seconds_pass(&mut h, 6);
    assert_eq!(answered.try_recv().unwrap()["result"]["answer"], Value::Null);
    assert_eq!(asks(&h), (true, false), "it has time to ask again");
    seconds_pass(&mut h, 21);
    assert_eq!(asks(&h), (false, true));
}

/// A question nobody fetches is not lost, and the person hears that nobody did.
#[test]
fn a_question_typed_while_the_agent_left_says_so_and_is_kept() {
    let (mut h, tx) = window();
    seconds_pass(&mut h, 0);
    shows(&mut h, &tx, "Count Off", 1);
    h.get_by_label("Ask about this…").focus();
    h.run_steps(2);
    h.event(Event::Text("Why?".into()));
    h.run_steps(2);
    seconds_pass(&mut h, 30);
    assert!(h.get_by_label("Ask about this…").is_focused(), "not taken away while they type");
    press(&mut h, Modifiers::NONE, Key::Enter);
    h.run_steps(2);
    assert!(h.query_by_label(NOT_ANSWERING).is_some());
    assert_eq!(state(&mut h, &tx)["question"], "Why?");
    h.run_steps(2);
    assert!(h.query_by_label("Waiting for your agent…").is_some(), "it has the question now");
    seconds_pass(&mut h, 80);
    assert!(h.query_by_label("Waiting for your agent…").is_some());
    seconds_pass(&mut h, 15);
    assert!(h.query_by_label(NOT_ANSWERING).is_some());
    shows(&mut h, &tx, "Count Off", 1);
    assert!(h.query_by_label("Ask about this…").is_some());
}

/// The Mix drawn as a window of its own, in a pass inside the main window's, as in the desktop app. Elsewhere in these tests
/// it is a panel in the main window.
#[test]
fn a_second_window_takes_nothing_from_the_tour() {
    let (mut h, tx) = window();
    crate::mix_separate::native_windows(&h.ctx);
    h.state_mut().run("window.mix_separate", json!({"value": true})).unwrap();
    h.run_steps(4);
    let shown = shows(&mut h, &tx, "Count Off", 1);
    assert_eq!(shown["ok"], true, "{shown}");
    h.run_steps(4);
    assert!(h.query_by_role_and_label(Role::Group, "Tour").is_some());
    assert!(h.query_by_label("It isn't on screen right now.").is_none());
    let listed = agent_sends(&mut h, &tx, "ui.tour.targets", json!({"filter": "count off"}));
    assert_ne!(listed["result"], json!([]), "what the main window has");
}

/// A step in the Mix, which then gets a window of its own: nothing in this window brings it back.
#[test]
fn a_step_in_the_mix_says_when_it_moved_to_a_window_of_its_own() {
    let (mut h, tx) = window();
    h.state_mut().run("window.mix", json!({})).unwrap();
    h.run_steps(4);
    let listed = agent_sends(&mut h, &tx, "ui.tour.targets", json!({"filter": "mute"}));
    let name = listed["result"][0]["name"].as_str().unwrap().to_owned();
    let shown = shows(&mut h, &tx, &name, 1);
    assert_eq!(shown["ok"], true, "{shown}");
    h.state_mut().ui.mix_separate = true;
    h.run_steps(4);
    assert!(h.query_by_label("Back to the Mix window").is_none());
    assert!(h.query_by_label("It is in the Mix window, which is a window of its own now.").is_some());
    h.state_mut().ui.mix_separate = false;
    h.run_steps(4);
    assert!(h.query_by_label("It is in the Mix window, which is a window of its own now.").is_none());
}

/// What was typed about one element is no question about another, in a later tour.
#[test]
fn a_half_typed_question_ends_with_its_tour() {
    for how in ["Stop", "Done", "clear"] {
        let (mut h, tx) = window();
        shows(&mut h, &tx, "Count Off", if how == "Done" { 3 } else { 1 });
        h.get_by_label("Ask about this…").focus();
        h.run_steps(2);
        h.event(Event::Text("Why?".into()));
        h.run_steps(2);
        assert_eq!(h.get_by_label("Ask about this…").value().as_deref(), Some("Why?"));
        if how == "clear" {
            agent_sends(&mut h, &tx, "ui.tour.show", json!({"clear": true}));
        } else {
            click(&mut h, how);
            state(&mut h, &tx);
        }
        assert_eq!(shows(&mut h, &tx, "Count Off", 1)["ok"], true, "{how}");
        assert_eq!(h.get_by_label("Ask about this…").value().unwrap_or_default(), "", "{how}");
    }
}

/// Asking what there is ends no tour, whatever else the request says.
#[test]
fn listing_what_is_on_screen_leaves_the_tour() {
    let (mut h, tx) = window();
    shows(&mut h, &tx, "Count Off", 1);
    let listed = agent_sends(&mut h, &tx, "ui.tour.targets", json!({"filter": "count off", "clear": true}));
    assert!(listed["result"].as_array().is_some_and(|found| !found.is_empty()), "{listed}");
    assert!(h.query_by_role_and_label(Role::Group, "Tour").is_some());
}

/// A card that says that the agent left has nothing to wait for: the window isn't drawn over and over.
#[test]
fn a_card_without_an_agent_asks_for_no_frames() {
    let (mut h, tx) = window();
    seconds_pass(&mut h, 0);
    shows(&mut h, &tx, "Count Off", 1);
    seconds_pass(&mut h, 25);
    h.run_steps(20);
    assert!(h.query_by_label(NOT_LISTENING).is_some());
    let why: Vec<_> = h.ctx.repaint_causes().iter().map(ToString::to_string).collect();
    assert!(!why.iter().any(|cause| cause.contains("agent_tour")), "{why:?}");
}
