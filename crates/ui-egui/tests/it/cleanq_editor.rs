//! CleanQ's editor in its plugin window: each gesture sets the parameters it should and nothing
//! else, through the insert's commands, as one undo step per gesture, and every control can be
//! reached and read by its name.

use super::midi_panel::finger;
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, Shape, TouchPhase, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_dsp::plugins::cleanq::dsp as q;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp};
use std::collections::BTreeMap;

const SLOT: usize = 4;

/// The demo session with CleanQ in a free insert slot of its first track, band 1 a bell at 1 kHz,
/// and that slot's window open.
fn harness() -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let track = app.engine.session().tracks[0].id;
    app.engine.execute("mix.insert", &json!({"track": track.0, "slot": SLOT, "plugin": "cleanq"})).unwrap();
    app.engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b01_on": 2.0}})).unwrap();
    app.ui.plugin_windows = vec![(track, SLOT)];
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1800.0, 1200.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    (h, track)
}

/// CleanQ's stored parameters, defaults filled in.
fn params(h: &Harness<'_, SoundApp>, track: TrackId) -> BTreeMap<&'static str, f32> {
    let session = h.state().engine.session();
    let insert = session.track(track).and_then(|t| t.mixer.inserts[SLOT].clone()).unwrap();
    let info = soundcraft_dsp::plugin_info("cleanq").unwrap();
    info.params.iter().map(|p| (p.id, insert.params.get(p.id).copied().unwrap_or(p.default))).collect()
}

/// The ids whose values differ between `a` and `b`.
fn changed(a: &BTreeMap<&'static str, f32>, b: &BTreeMap<&'static str, f32>) -> Vec<&'static str> {
    a.iter().filter(|(id, v)| b.get(*id).is_none_or(|w| (*v - w).abs() > 1e-6)).map(|(id, _)| *id).collect()
}

/// The bands playback holds soloed for listening: (slot, band).
fn auditioned(h: &Harness<'_, SoundApp>) -> Vec<(usize, f32)> {
    h.state().engine.auditions().iter().flatten().map(|a| (a.slot, a.band)).collect()
}

fn steps(h: &Harness<'_, SoundApp>) -> usize {
    h.state().engine.undo_history().len()
}

/// The node of band `n` (1-based).
fn node(h: &Harness<'_, SoundApp>, n: usize) -> Rect {
    h.get_by_role_and_label(Role::Slider, &format!("Band {n}")).rect()
}

fn graph(h: &Harness<'_, SoundApp>) -> Rect {
    h.get_by_label("Frequency response").rect()
}

fn button(h: &mut Harness<'_, SoundApp>, pos: Pos2, button: PointerButton, pressed: bool, modifiers: Modifiers) {
    h.event(Event::ModifiersChanged(modifiers));
    h.event(Event::PointerButton { pos, button, pressed, modifiers });
    h.run_steps(1);
}

fn move_to(h: &mut Harness<'_, SoundApp>, pos: Pos2) {
    h.event(Event::PointerMoved(pos));
    h.run_steps(1);
}

fn click_at(h: &mut Harness<'_, SoundApp>, pos: Pos2, b: PointerButton) {
    move_to(h, pos);
    button(h, pos, b, true, Modifiers::NONE);
    button(h, pos, b, false, Modifiers::NONE);
    h.run_steps(2);
}

fn double_click_at(h: &mut Harness<'_, SoundApp>, pos: Pos2) {
    move_to(h, pos);
    for _ in 0..2 {
        button(h, pos, PointerButton::Primary, true, Modifiers::NONE);
        button(h, pos, PointerButton::Primary, false, Modifiers::NONE);
    }
    h.run_steps(2);
}

/// Drags from `from` by `by` in eight steps, holding `modifiers`.
fn drag(h: &mut Harness<'_, SoundApp>, from: Pos2, by: egui::Vec2, modifiers: Modifiers) {
    move_to(h, from);
    button(h, from, PointerButton::Primary, true, modifiers);
    for i in 1..=8 {
        h.event(Event::PointerMoved(from + by * (i as f32 / 8.0)));
        h.run_steps(1);
    }
    button(h, from + by, PointerButton::Primary, false, modifiers);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
}

fn key(h: &mut Harness<'_, SoundApp>, k: Key) {
    h.key_press(k);
    h.run_steps(2);
}

#[test]
fn dragging_a_node_moves_its_band_as_one_undo_step() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    let n = steps(&h);
    let at = node(&h, 1).center();
    drag(&mut h, at, vec2(80.0, -60.0), Modifiers::NONE);
    let after = params(&h, track);
    assert_eq!(changed(&before, &after), vec!["b01_freq", "b01_gain"]);
    assert!(after["b01_freq"] > before["b01_freq"] && after["b01_gain"] > before["b01_gain"], "{after:?}");
    assert_eq!(steps(&h), n + 1, "one drag, one undo step");
    h.state_mut().engine.undo();
    assert!(changed(&before, &params(&h, track)).is_empty());
}

#[test]
fn shift_drags_finer_and_ctrl_keeps_to_one_axis() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    drag(&mut h, at, vec2(0.0, -80.0), Modifiers::NONE);
    let plain = params(&h, track)["b01_gain"];
    h.state_mut().engine.undo();
    h.run_steps(2);
    let at = node(&h, 1).center();
    drag(&mut h, at, vec2(0.0, -80.0), Modifiers::SHIFT);
    let fine = params(&h, track)["b01_gain"];
    assert!(fine > 0.0 && fine < plain * 0.5, "Shift moves a quarter as far: {fine} vs {plain}");
    h.state_mut().engine.undo();
    h.run_steps(2);
    let before = params(&h, track);
    let at = node(&h, 1).center();
    drag(&mut h, at, vec2(90.0, -20.0), Modifiers::CTRL);
    assert_eq!(changed(&before, &params(&h, track)), vec!["b01_freq"], "mostly across: the gain stays");
}

#[test]
fn a_double_click_on_the_graph_adds_a_bell_there() {
    let (mut h, track) = harness();
    let g = graph(&h);
    let n = steps(&h);
    double_click_at(&mut h, g.center() + vec2(-200.0, -60.0));
    let p = params(&h, track);
    assert_eq!(p["b02_on"], 2.0, "the first free band");
    assert_eq!(p["b02_type"], 0.0, "a bell");
    assert!(p["b02_freq"] < 1000.0 && p["b02_gain"] > 0.0, "left of 1 kHz and above 0 dB: {} Hz {} dB", p["b02_freq"], p["b02_gain"]);
    assert_eq!(steps(&h), n + 1);
    assert!(h.query_by_label("Close the band card").is_some(), "the new band's card is open");
}

#[test]
fn a_right_click_removes_a_band_and_a_double_click_makes_it_dynamic() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    double_click_at(&mut h, at);
    assert_eq!(params(&h, track)["b01_dyn"], 1.0);
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Secondary);
    assert_eq!(params(&h, track)["b01_on"], 0.0);
    assert!(h.query_by_role_and_label(Role::Slider, "Band 1").is_none(), "its node is gone");
}

#[test]
fn the_wheel_over_a_node_turns_its_q_as_one_step() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    let n = steps(&h);
    let at = node(&h, 1).center();
    move_to(&mut h, at);
    for _ in 0..3 {
        h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(1);
    }
    let after = params(&h, track);
    assert_eq!(changed(&before, &after), vec!["b01_q"]);
    assert!(after["b01_q"] > before["b01_q"]);
    assert_eq!(steps(&h), n + 1, "a run of notches is one undo step");
}

#[test]
fn the_keys_edit_the_focused_band() {
    let (mut h, track) = harness();
    h.get_by_role_and_label(Role::Slider, "Band 1").focus();
    h.run_steps(2);
    let before = params(&h, track);
    key(&mut h, Key::ArrowRight);
    let right = params(&h, track);
    assert_eq!(changed(&before, &right), vec!["b01_freq"]);
    assert!(right["b01_freq"] > before["b01_freq"]);
    key(&mut h, Key::ArrowUp);
    let up = params(&h, track);
    assert_eq!(changed(&right, &up), vec!["b01_gain"]);
    assert!(up["b01_gain"] > 0.0);
    key(&mut h, Key::PageUp);
    assert!(params(&h, track)["b01_q"] > up["b01_q"]);
    key(&mut h, Key::D);
    assert_eq!(params(&h, track)["b01_dyn"], 1.0);
    key(&mut h, Key::Delete);
    assert_eq!(params(&h, track)["b01_on"], 0.0);
}

/// Presses that arrive in one frame (a key held down repeating) each count, from where the one
/// before left the band.
#[test]
fn keys_in_one_frame_each_take_their_step() {
    let (mut h, track) = harness();
    h.get_by_role_and_label(Role::Slider, "Band 1").focus();
    h.run_steps(2);
    let press = |h: &mut Harness<'_, SoundApp>, keys: &[Key]| {
        // Straight into the next frame's input: queued events would get a frame each.
        for (n, k) in keys.iter().enumerate() {
            h.input_mut().events.push(Event::Key { key: *k, physical_key: None, pressed: true, repeat: n > 0, modifiers: Modifiers::NONE });
        }
        h.run_steps(2);
    };
    let before = params(&h, track)["b01_freq"];
    press(&mut h, &[Key::ArrowRight]);
    let one = params(&h, track)["b01_freq"];
    press(&mut h, &[Key::ArrowRight, Key::ArrowRight]);
    let three = params(&h, track)["b01_freq"];
    assert!((three / one - (one / before).powi(2)).abs() < 1e-3, "two presses, two steps: {before} {one} {three}");
    press(&mut h, &[Key::ArrowRight, Key::ArrowLeft]);
    assert!((params(&h, track)["b01_freq"] - three).abs() < 1e-2, "there and back again ends where it began");
}

#[test]
fn escape_on_a_node_closes_its_card() {
    let (mut h, _) = harness();
    h.get_by_role_and_label(Role::Slider, "Band 1").focus();
    h.run_steps(2);
    assert!(h.query_by_label("Close the band card").is_some(), "focusing the node selects its band");
    key(&mut h, Key::Escape);
    assert!(h.query_by_label("Close the band card").is_none(), "Escape clears the selection");
}

#[test]
fn sweep_boosts_and_solos_then_cuts() {
    let (mut h, track) = harness();
    h.get_by_role_and_label(Role::Slider, "Band 1").focus();
    h.run_steps(2);
    key(&mut h, Key::S);
    let p = params(&h, track);
    assert_eq!((p["b01_gain"], p["b01_q"], p["solo"]), (12.0, 12.0, 1.0), "a narrow boost, soloed");
    key(&mut h, Key::S);
    let p = params(&h, track);
    assert_eq!((p["b01_gain"], p["solo"]), (-6.0, 0.0), "then a cut, the solo off");
    assert!(p["b01_q"] >= 6.0);
}

#[test]
fn alt_on_a_node_solos_its_band_while_held() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    move_to(&mut h, at);
    button(&mut h, at, PointerButton::Primary, true, Modifiers::ALT);
    assert_eq!(auditioned(&h), [(SLOT, 1.0)], "band 1 plays soloed");
    assert_eq!(params(&h, track)["solo"], 0.0, "beside the session, not in it");
    button(&mut h, at, PointerButton::Primary, false, Modifiers::ALT);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(1);
    assert!(auditioned(&h).is_empty(), "the solo ends when the button comes up");
}

#[test]
fn a_corner_shortcut_adds_its_band_by_click_or_drag() {
    let (mut h, track) = harness();
    h.get_by_label("Add a Low Cut").click();
    h.run_steps(3);
    let p = params(&h, track);
    assert_eq!((p["b02_on"], p["b02_type"], p["b02_gain"]), (2.0, 3.0, 0.0), "a low cut, no gain");
    let from = h.get_by_label("Add a High Shelf").rect().center();
    let to = graph(&h).center();
    drag(&mut h, from, to - from, Modifiers::NONE);
    let p = params(&h, track);
    assert_eq!((p["b03_on"], p["b03_type"]), (2.0, 2.0), "a high shelf where it was let go");
    assert!(p["b03_freq"] > 200.0 && p["b03_freq"] < 5000.0, "{}", p["b03_freq"]);
}

#[test]
fn a_corner_shortcut_whose_finger_the_system_takes_back_adds_no_band_then_or_later() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    let [from, other] = ["Add a Low Cut", "Add a High Shelf"].map(|name| h.get_by_label(name).rect().center());
    let to = graph(&h).center();
    for (phase, pos) in [(TouchPhase::Start, from), (TouchPhase::Move, to), (TouchPhase::Cancel, to)] {
        finger(&mut h, phase, pos);
    }
    // Held long enough to be a drag, which goes nowhere.
    button(&mut h, other, PointerButton::Primary, true, Modifiers::NONE);
    h.run_steps(60);
    button(&mut h, other, PointerButton::Primary, false, Modifiers::NONE);
    assert_eq!(changed(&before, &params(&h, track)), [""; 0]);
}

#[test]
fn the_card_edits_its_band() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    // Type and place are radio rows.
    h.get_by_role_and_label(Role::RadioButton, "High Cut").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["b01_type"], 4.0);
    assert!(h.query_by_label("Slope").is_some(), "a cut shows its slope in place of the gain");
    h.get_by_role_and_label(Role::RadioButton, "Mid").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["b01_place"], 3.0);
    // A typed frequency.
    let n = steps(&h);
    h.get_by_label("Freq").click();
    h.run_steps(2);
    h.event(Event::Key { key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
    h.event(Event::Text("2.5k".into()));
    h.run_steps(1);
    key(&mut h, Key::Enter);
    assert!((params(&h, track)["b01_freq"] - 2500.0).abs() < 1.0, "{}", params(&h, track)["b01_freq"]);
    assert_eq!(steps(&h), n + 1);
    h.get_by_label("On, band on").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["b01_on"], 1.0, "On switches the band off (bypassed), keeping it");
}

#[test]
fn the_dynamics_show_for_a_dynamic_band() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    assert!(h.query_by_label("Thresh").is_none());
    h.get_by_label("Dyn, dynamic").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["b01_dyn"], 1.0);
    for name in ["Thresh", "Range", "Attack", "Release"] {
        assert!(h.query_by_label(name).is_some(), "{name}");
    }
}

#[test]
fn the_top_bar_reaches_the_insert() {
    let (mut h, track) = harness();
    let bypassed = |h: &Harness<'_, SoundApp>| h.state().engine.session().track(track).unwrap().mixer.inserts[SLOT].as_ref().unwrap().bypass;
    h.get_by_label("Byp, bypass").click();
    h.run_steps(3);
    assert!(bypassed(&h));
    h.get_by_label("\u{00D8}, polarity invert").click();
    h.get_by_label("Auto, auto gain").click();
    h.run_steps(3);
    let p = params(&h, track);
    assert_eq!((p["invert"], p["auto_gain"]), (1.0, 1.0));
    // The Out slider: a drag is one step.
    let n = steps(&h);
    let out = h.get_by_role_and_label(Role::Slider, "OUT").rect();
    drag(&mut h, out.center(), vec2(30.0, 0.0), Modifiers::NONE);
    assert!(params(&h, track)["output_gain"] > 1.0);
    assert_eq!(steps(&h), n + 1);
    // Undo comes from the bar too.
    h.get_by_label("Undo").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["output_gain"], 0.0);
}

#[test]
fn a_and_b_swap_the_settings() {
    let (mut h, track) = harness();
    let a = params(&h, track);
    h.get_by_label("A, switch between A and B").click();
    h.run_steps(3);
    assert!(changed(&a, &params(&h, track)).is_empty(), "B starts empty: nothing to put on");
    h.get_by_role_and_label(Role::Slider, "Band 1").focus();
    h.run_steps(2);
    key(&mut h, Key::ArrowUp);
    let b = params(&h, track);
    let n = steps(&h);
    h.get_by_label("B, switch between A and B").click();
    h.run_steps(3);
    assert!(changed(&a, &params(&h, track)).is_empty(), "back to A");
    assert_eq!(steps(&h), n + 1, "the switch is one undo step");
    h.get_by_label("A, switch between A and B").click();
    h.run_steps(3);
    assert!(changed(&b, &params(&h, track)).is_empty(), "and to B again");
}

#[test]
fn every_control_is_named_and_the_tab_key_reaches_the_card() {
    let (mut h, _) = harness();
    let node = h.get_by_role_and_label(Role::Slider, "Band 1");
    assert!(node.value().is_some_and(|v| v.contains("Bell") && v.contains("1.00 kHz")), "{:?}", node.value());
    node.focus();
    h.run_steps(2);
    // The focused node is the selected band: its card opens, and Tab walks into it.
    assert!(h.query_by_label("Close the band card").is_some());
    let names = ["Freq", "Gain", "Q", "Remove the band"];
    let mut reached = Vec::new();
    for _ in 0..24 {
        key(&mut h, Key::Tab);
        reached.extend(names.iter().filter(|n| h.query_by_label(n).is_some_and(|f| f.is_focused())));
    }
    for n in names {
        assert!(reached.contains(&n), "Tab reaches {n}: {reached:?}");
    }
}

#[test]
fn clicks_on_the_band_card_stay_on_the_card() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    let close = h.get_by_label("Close the band card").rect();
    // The card's head between the band's name and Close, and its padding right of Close: no
    // control there, only the card over the graph.
    let spots = [close.center() - vec2(40.0, 0.0), close.right_center() + vec2(5.0, 0.0)];
    let before = params(&h, track);
    let n = steps(&h);
    for spot in spots {
        click_at(&mut h, spot, PointerButton::Primary);
        assert!(h.query_by_label("Close the band card").is_some(), "a click on the card keeps it open");
        double_click_at(&mut h, spot);
        assert!(h.query_by_label("Close the band card").is_some(), "so does a double click");
    }
    assert!(changed(&before, &params(&h, track)).is_empty(), "the graph under the card adds no band");
    assert_eq!(steps(&h), n);

    // A band hidden under the card: the wheel and a double click there do not reach its node.
    h.state_mut()
        .engine
        .execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b02_on": 2.0, "b02_freq": 1600.0}}))
        .unwrap();
    h.run_steps(3);
    let hidden = node(&h, 2).center();
    let card = Rect::from_min_max(close.left_top() - vec2(220.0, 10.0), close.right_bottom() + vec2(10.0, 120.0));
    assert!(card.contains(hidden), "band 2's node {hidden:?} sits under the card {card:?}");
    let before = params(&h, track);
    move_to(&mut h, hidden);
    h.event(wheel_event(1.0));
    h.run_steps(2);
    double_click_at(&mut h, hidden);
    assert!(changed(&before, &params(&h, track)).is_empty(), "the hidden band keeps its Q and stays static");
    assert!(h.query_by_label("Close the band card").is_some());
}

#[test]
fn close_shuts_the_card_for_good() {
    let (mut h, _) = harness();
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Close the band card").click();
    h.run_steps(4);
    assert!(h.query_by_label("Close the band card").is_none(), "the card stays closed");
    assert!(h.get_by_label("Frequency response").is_focused(), "the focus goes back to the graph");
}

fn wheel_event(lines: f32) -> Event {
    Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, lines),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn a_drag_right_after_the_wheel_stays_one_undo_step() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    move_to(&mut h, at);
    h.event(wheel_event(1.0));
    h.run_steps(1);
    let n = steps(&h);
    // A slow drag that outlasts the wheel's pause.
    button(&mut h, at, PointerButton::Primary, true, Modifiers::NONE);
    for i in 1..=60 {
        h.event(Event::PointerMoved(at + vec2(i as f32, -(i as f32) * 0.5)));
        h.run_steps(1);
    }
    button(&mut h, at + vec2(60.0, -30.0), PointerButton::Primary, false, Modifiers::NONE);
    h.run_steps(2);
    assert!(params(&h, track)["b01_gain"] > 0.0);
    assert_eq!(steps(&h), n + 1, "{:?}", h.state().engine.undo_history());
}

#[test]
fn two_wheel_notches_in_one_frame_turn_q_twice() {
    let (mut h, track) = harness();
    let q = params(&h, track)["b01_q"];
    let at = node(&h, 1).center();
    move_to(&mut h, at);
    h.input_mut().events.extend([wheel_event(1.0), wheel_event(1.0)]);
    h.run_steps(1);
    let turned = params(&h, track)["b01_q"] / q;
    assert!(turned > 1.08f32.powf(1.5), "two notches, one step: x{turned}");
}

#[test]
fn a_node_outside_a_narrow_range_stays_on_the_graph_and_can_be_moved() {
    let (mut h, track) = harness();
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b01_gain": 12.0}})).unwrap();
    h.run_steps(2);
    h.get_by_label("\u{00B1}18, gain range").click();
    h.run_steps(2);
    h.get_by_label("\u{00B1}6 dB").click();
    h.run_steps(3);
    let (n, g) = (node(&h, 1), graph(&h));
    assert!(g.contains(n.center()), "the node {n:?} is on the graph {g:?}");
    // Across: the gain stays where it is, not at the edge it is drawn on.
    drag(&mut h, n.center(), vec2(60.0, 0.0), Modifiers::NONE);
    let p = params(&h, track);
    assert!((p["b01_gain"] - 12.0).abs() < 0.01, "{}", p["b01_gain"]);
    // Down a little: the gain eases down from +12 instead of jumping to the edge.
    let at = node(&h, 1).center();
    drag(&mut h, at, vec2(0.0, 20.0), Modifiers::NONE);
    let g = params(&h, track)["b01_gain"];
    assert!(g < 12.0 && g > 9.0, "{g}");
}

#[test]
fn a_held_solo_leaves_no_undo_step() {
    let (mut h, track) = harness();
    let n = steps(&h);
    let at = node(&h, 1).center();
    move_to(&mut h, at);
    button(&mut h, at, PointerButton::Primary, true, Modifiers::ALT);
    assert_eq!(auditioned(&h), [(SLOT, 1.0)]);
    button(&mut h, at, PointerButton::Primary, false, Modifiers::ALT);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
    assert!(auditioned(&h).is_empty());
    assert_eq!(params(&h, track)["solo"], 0.0);
    assert_eq!(steps(&h), n, "{:?}", h.state().engine.undo_history());
}

#[test]
fn an_undone_sweep_starts_again() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    assert!(h.query_by_label("Cut it").is_some());
    h.get_by_label("Undo").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["b01_gain"], 0.0);
    assert!(h.query_by_label("Cut it").is_none(), "the card offers Sweep again");
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["b01_gain"], 12.0, "a new sweep, not the cut");
}

/// An Undo that changes nothing in the swept insert (a pan on another track taken back) leaves the
/// sweep going: the band stays parked and soloed, and the card still offers to end it.
#[test]
fn an_undo_elsewhere_leaves_a_sweep_going() {
    let (mut h, track) = harness();
    let other = h.state().engine.session().tracks[1].id;
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    assert!(h.query_by_label("Cut it").is_some());
    let solo = params(&h, track)["solo"];
    assert_eq!(solo, 1.0);
    let pan = h.state().engine.session().track(other).unwrap().mixer.pan.clone();
    h.state_mut().engine.execute("mix.pan", &json!({"track": other.0, "pan": 0.37})).unwrap();
    assert_ne!(h.state().engine.session().track(other).unwrap().mixer.pan, pan, "the pan moved");
    h.run_steps(3);
    assert!(h.state_mut().engine.undo());
    h.run_steps(3);
    assert_eq!(h.state().engine.session().track(other).unwrap().mixer.pan, pan, "the pan was taken back");
    assert!(h.query_by_label("Cut it").is_some(), "the sweep is still on");
    assert_eq!(params(&h, track)["solo"], solo);
    // Ending it still puts back the solo it replaced.
    h.get_by_label("Cut it").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["solo"], 0.0);
}

#[test]
fn a_notch_or_band_pass_has_no_slope() {
    let (mut h, _) = harness();
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    for kind in ["Notch", "Band Pass"] {
        h.get_by_role_and_label(Role::RadioButton, kind).click();
        h.run_steps(3);
        assert!(h.query_by_label("Slope").is_none(), "{kind}");
    }
    h.get_by_role_and_label(Role::RadioButton, "Low Cut").click();
    h.run_steps(3);
    assert!(h.query_by_label("Slope").is_some(), "a cut keeps its slope");
}

#[test]
fn the_add_button_is_named_by_its_label() {
    let (h, _) = harness();
    assert!(h.query_by_label("+ Band, add a band").is_some());
}

#[test]
fn a_held_solo_keeps_redo() {
    let (mut h, track) = harness();
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b01_gain": 3.0}})).unwrap();
    h.state_mut().engine.undo();
    h.run_steps(2);
    let at = node(&h, 1).center();
    move_to(&mut h, at);
    button(&mut h, at, PointerButton::Primary, true, Modifiers::ALT);
    button(&mut h, at, PointerButton::Primary, false, Modifiers::ALT);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
    assert!(h.state().engine.can_redo(), "the held solo did not clear Redo");
}

#[test]
fn an_undone_sweep_from_a_parked_boost_starts_again() {
    let (mut h, track) = harness();
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b01_gain": 12.0, "b01_q": 12.0}})).unwrap();
    h.run_steps(2);
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["solo"], 1.0);
    h.get_by_label("Undo").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["solo"], 0.0);
    assert!(h.query_by_label("Cut it").is_none(), "the gain and Q still look parked, but the sweep was undone");
}

#[test]
fn wheel_movement_over_one_node_does_not_count_toward_the_next() {
    let (mut h, track) = harness();
    h.state_mut()
        .engine
        .execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b02_on": 2.0, "b02_freq": 5000.0}}))
        .unwrap();
    h.run_steps(2);
    let points = |y: f32| Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, y),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    };
    let q = params(&h, track)["b02_q"];
    let a = node(&h, 1).center();
    move_to(&mut h, a);
    h.event(points(30.0));
    h.run_steps(1);
    let b = node(&h, 2).center();
    move_to(&mut h, b);
    h.event(points(20.0));
    h.run_steps(1);
    assert_eq!(params(&h, track)["b02_q"], q, "20 points over band 2 is less than a notch");
}

/// Alt held on band 1's node: its audition starts.
fn hold_band_1(h: &mut Harness<'_, SoundApp>) {
    let at = node(h, 1).center();
    move_to(h, at);
    button(h, at, PointerButton::Primary, true, Modifiers::ALT);
    assert_eq!(auditioned(h), [(SLOT, 1.0)]);
}

#[test]
fn a_held_solo_follows_its_insert_and_ends_on_release() {
    let (mut h, track) = harness();
    hold_band_1(&mut h);
    h.state_mut().engine.execute("mix.insert_move", &json!({"track": track.0, "from": SLOT, "to": 7})).unwrap();
    h.run_steps(1);
    assert_eq!(auditioned(&h), [(7, 1.0)], "the audition moved with its insert");
    let at = Pos2::new(5.0, 5.0);
    button(&mut h, at, PointerButton::Primary, false, Modifiers::ALT);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
    assert!(auditioned(&h).is_empty(), "the release ends it though the editor's insert moved away");
    let stored = h.state().engine.session().track(track).and_then(|t| t.mixer.inserts[7].as_ref()).map(|i| i.params["solo"]);
    assert_eq!(stored, Some(0.0));
}

#[test]
fn closing_the_window_ends_a_held_solo() {
    let (mut h, _) = harness();
    hold_band_1(&mut h);
    soundcraft_ui_egui::menus::invoke_menu(h.state_mut(), "window.close", "");
    h.run_steps(1);
    assert!(auditioned(&h).is_empty(), "closed with the button still down");
}

#[test]
fn editing_a_parked_sweep_by_hand_ends_it() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    assert!(h.query_by_label("Cut it").is_some());
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b01_gain": 7.0}})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Cut it").is_none(), "the edit ended the sweep");
    assert_eq!(params(&h, track)["solo"], 0.0, "and put the solo back");
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["b01_gain"], 12.0, "a new sweep, not the cut over the edit");
}

/// A new insert in the slot is not the one the sweep was on: the sweep ends, and the solo the old
/// insert had is not written over the new one's.
#[test]
fn replacing_the_insert_ends_a_sweep_without_touching_the_new_one() {
    let (mut h, track) = harness();
    h.state_mut()
        .engine
        .execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b03_on": 2.0, "b03_freq": 3000.0, "solo": 3.0}}))
        .unwrap();
    h.run_steps(1);
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["solo"], 1.0, "the sweep solos band 1");
    let e = &mut h.state_mut().engine;
    e.execute("mix.insert", &json!({"track": track.0, "slot": SLOT, "plugin": "cleanq", "params": {"b01_on": 2.0, "b03_on": 2.0, "solo": 1.0}}))
        .unwrap();
    let n = steps(&h);
    h.run_steps(3);
    assert!(h.query_by_label("Cut it").is_none(), "the sweep ended");
    assert_eq!(params(&h, track)["solo"], 1.0, "the new insert keeps its own solo");
    assert_eq!(steps(&h), n, "and gets no step it didn't ask for");
}

/// A replacement set exactly like the swept insert is still a new insert: the sweep ends, and Cut it
/// is not offered against it.
#[test]
fn a_replacement_set_alike_still_ends_the_sweep() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    let same = params(&h, track);
    let set: serde_json::Map<String, serde_json::Value> = same.iter().map(|(k, v)| ((*k).to_string(), json!(v))).collect();
    h.state_mut().engine.execute("mix.insert", &json!({"track": track.0, "slot": SLOT, "plugin": "cleanq", "params": set})).unwrap();
    h.run_steps(3);
    assert_eq!(params(&h, track), same, "the replacement is set alike");
    assert!(h.query_by_label("Cut it").is_none(), "the sweep ended with its insert");
}

/// A track added elsewhere is not a change to this insert: a hand edit that ends the sweep in the
/// same frame still puts its solo back.
#[test]
fn a_new_track_does_not_keep_a_sweep_s_solo() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["solo"], 1.0);
    let e = &mut h.state_mut().engine;
    e.execute("track.new", &json!({})).unwrap();
    e.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b01_q": 3.0}})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Cut it").is_none(), "the edit ended the sweep");
    assert_eq!(params(&h, track)["solo"], 0.0, "and put the solo back");
}

/// A key that ends a sweep and the solo it puts back are one Undo.
#[test]
fn a_key_that_ends_a_sweep_undoes_with_its_solo() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    let swept = params(&h, track);
    h.get_by_role_and_label(Role::Slider, "Band 1").focus();
    h.run_steps(2);
    key(&mut h, Key::ArrowDown);
    h.run_steps(3);
    let after = params(&h, track);
    assert!(after["b01_gain"] < swept["b01_gain"], "the key moved the gain");
    assert_eq!(after["solo"], 0.0, "the sweep ended and put the solo back");
    assert!(h.state_mut().engine.undo());
    h.run_steps(3);
    assert_eq!(params(&h, track), swept, "one Undo takes back both");
}

/// Two presses in one frame are two steps, and the solo belongs to the first, the one that ended the
/// sweep: one Undo takes back only the second press, the next the first with the solo.
#[test]
fn the_first_of_two_keys_in_a_frame_takes_the_sweep_s_solo() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    let swept = params(&h, track);
    h.get_by_role_and_label(Role::Slider, "Band 1").focus();
    h.run_steps(2);
    for repeat in [false, true] {
        h.input_mut().events.push(Event::Key { key: Key::ArrowDown, physical_key: None, pressed: true, repeat, modifiers: Modifiers::NONE });
    }
    h.run_steps(3);
    let both = params(&h, track);
    assert_eq!(both["solo"], 0.0, "the sweep ended and put the solo back");
    assert!(h.state_mut().engine.undo());
    h.run_steps(3);
    let first = params(&h, track);
    assert!(first["b01_gain"] > both["b01_gain"] && first["b01_gain"] < swept["b01_gain"], "only the second press is undone");
    assert_eq!(first["solo"], 0.0, "the solo stays with the press that ended the sweep");
    assert!(h.state_mut().engine.undo());
    h.run_steps(3);
    assert_eq!(params(&h, track), swept, "the first press goes with its solo");
}

/// A button whose label changes when pressed keeps the focus, so the key presses it back.
#[test]
fn a_button_that_changes_its_label_keeps_the_focus() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("On, band on").focus();
    h.run_steps(2);
    key(&mut h, Key::Enter);
    assert_eq!(params(&h, track)["b01_on"], 1.0, "the band off");
    assert!(h.get_by_label("Off, band on").is_focused(), "the focus stays on the button");
    key(&mut h, Key::Enter);
    assert_eq!(params(&h, track)["b01_on"], 2.0, "and on again by the same key");
}

/// The arrows stay with the focused OUT slider: each press is a step of it.
#[test]
fn the_out_slider_keeps_its_arrows() {
    let (mut h, track) = harness();
    h.get_by_role_and_label(Role::Slider, "OUT").focus();
    h.run_steps(2);
    for _ in 0..3 {
        key(&mut h, Key::ArrowRight);
    }
    assert!(h.get_by_role_and_label(Role::Slider, "OUT").is_focused(), "the focus stays on OUT");
    assert!(params(&h, track)["output_gain"] > 1.4, "three steps up: {}", params(&h, track)["output_gain"]);
}

/// A message shown away from focus is said too: a polite live region with its text.
#[test]
fn the_editors_messages_are_announced() {
    let (mut h, _) = harness();
    h.get_by_label("A to B, copy to the other slot").click();
    h.run_steps(2);
    let node = h.get_by_role_and_label(Role::Status, "A copied to the other slot");
    assert_eq!(egui_kittest::kittest::NodeT::accesskit_node(&node).live(), egui::accesskit::Live::Polite);
}

#[test]
fn releasing_a_held_solo_leaves_another_audition_on_the_track() {
    let (mut h, track) = harness();
    let e = &mut h.state_mut().engine;
    e.execute("mix.insert", &json!({"track": track.0, "slot": 5, "plugin": "cleanq"})).unwrap();
    e.execute("mix.insert_audition", &json!({"track": track.0, "insert": 5, "band": 3})).unwrap();
    h.run_steps(1);
    let at = node(&h, 1).center();
    move_to(&mut h, at);
    button(&mut h, at, PointerButton::Primary, true, Modifiers::ALT);
    assert_eq!(auditioned(&h).len(), 2);
    button(&mut h, at, PointerButton::Primary, false, Modifiers::ALT);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
    assert_eq!(auditioned(&h), [(5, 3.0)], "only the editor's own audition ended");
}

#[test]
fn deleting_a_swept_band_puts_back_the_solo_it_replaced() {
    let (mut h, track) = harness();
    h.state_mut()
        .engine
        .execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"solo": 1.0, "b02_on": 2.0, "b02_freq": 3000.0}}))
        .unwrap();
    h.run_steps(1);
    let at = node(&h, 2).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["solo"], 2.0, "the sweep solos band 2");
    let n = steps(&h);
    let at = node(&h, 2).center();
    click_at(&mut h, at, PointerButton::Secondary);
    let p = params(&h, track);
    assert_eq!(p["solo"], 1.0, "band 1's solo again, not the deleted band's");
    assert_eq!(steps(&h), n + 1, "one step");
}

#[test]
fn deleting_a_soloed_band_ends_its_solo() {
    let (mut h, track) = harness();
    h.state_mut()
        .engine
        .execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"solo": 2.0, "b02_on": 2.0, "b02_freq": 3000.0}}))
        .unwrap();
    h.run_steps(1);
    let at = node(&h, 2).center();
    click_at(&mut h, at, PointerButton::Secondary);
    assert_eq!(params(&h, track)["solo"], 0.0);
}

#[test]
fn a_band_added_where_a_soloed_band_was_freed_is_not_soloed() {
    let (mut h, track) = harness();
    // Band 2 soloed, then freed by a command: the solo is left on the free slot.
    let e = &mut h.state_mut().engine;
    e.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b02_on": 2.0, "solo": 2.0}})).unwrap();
    e.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b02_on": 0.0}})).unwrap();
    h.run_steps(1);
    h.get_by_label("Add a Low Cut").click();
    h.run_steps(3);
    let p = params(&h, track);
    assert_eq!(p["b02_on"], 2.0, "the new band took the free slot");
    assert_eq!(p["solo"], 0.0, "without the old band's solo");
}

#[test]
fn a_sweep_never_restores_a_solo_onto_a_band_added_after_its_band_was_freed() {
    let (mut h, track) = harness();
    // Band 1 soloed, then a sweep of band 2 saves that solo.
    let e = &mut h.state_mut().engine;
    e.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"solo": 1.0, "b02_on": 2.0, "b02_freq": 3000.0}})).unwrap();
    h.run_steps(1);
    let at = node(&h, 2).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["solo"], 2.0);
    // Band 1 freed by a command, then a new band takes its slot.
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b01_on": 0.0}})).unwrap();
    h.run_steps(1);
    h.get_by_label("Add a Low Cut").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["b01_on"], 2.0, "the new band took band 1's slot");
    // Band 2's Q changed by hand ends the sweep.
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b02_q": 3.0}})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Cut it").is_none(), "the sweep ended");
    assert_eq!(params(&h, track)["solo"], 0.0, "not the new band 1");
}

/// The same, with the band freed and its slot filled again by two commands before the editor draws
/// a frame: the insert then looks as it did, but the saved solo was the removed band's.
#[test]
fn a_sweep_never_restores_a_solo_onto_a_band_refilled_between_frames() {
    let (mut h, track) = harness();
    let e = &mut h.state_mut().engine;
    e.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"solo": 1.0, "b02_on": 2.0, "b02_freq": 3000.0}})).unwrap();
    h.run_steps(1);
    let at = node(&h, 2).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    assert_eq!(params(&h, track)["solo"], 2.0);
    let e = &mut h.state_mut().engine;
    e.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b01_on": 0.0}})).unwrap();
    e.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b01_on": 2.0, "b01_freq": 200.0}})).unwrap();
    h.run_steps(1);
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b02_q": 3.0}})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Cut it").is_none(), "the sweep ended");
    assert_eq!(params(&h, track)["solo"], 0.0, "not the band that took band 1's slot");
}

/// A band turned off and on again is still the same band: the sweep puts its solo back.
#[test]
fn a_sweep_restores_a_solo_on_a_band_switched_off_and_on() {
    let (mut h, track) = harness();
    let e = &mut h.state_mut().engine;
    e.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"solo": 1.0, "b02_on": 2.0, "b02_freq": 3000.0}})).unwrap();
    h.run_steps(1);
    let at = node(&h, 2).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_label("Sweep").click();
    h.run_steps(3);
    let e = &mut h.state_mut().engine;
    e.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b01_on": 1.0}})).unwrap();
    e.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b01_on": 2.0}})).unwrap();
    h.run_steps(1);
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"b02_q": 3.0}})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Cut it").is_none(), "the sweep ended");
    assert_eq!(params(&h, track)["solo"], 1.0, "band 1's solo back");
}

/// How far the summed curve strays from its 0 dB line, in points: the curve as painted, the one
/// line across the graph wider than the bands' own.
fn sum_height(h: &Harness<'_, SoundApp>) -> f32 {
    let graph = graph(h);
    let sums: Vec<f32> = h
        .output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            Shape::Path(p) if !p.closed && p.stroke.width > 1.8 => {
                let r = Rect::from_points(&p.points);
                (graph.contains_rect(r) && r.width() > graph.width() * 0.8).then(|| r.height())
            }
            _ => None,
        })
        .collect();
    let [sum] = sums.as_slice() else { panic!("one summed curve, found {sums:?}") };
    *sum
}

/// A Side band plays on a stereo track and changes nothing on a mono one, so it bends the summed
/// curve the editor draws on the first and leaves it flat on the second.
#[test]
fn a_side_band_bends_the_drawn_sum_on_stereo_but_not_on_mono() {
    let drawn = |format: &str, place: i32| {
        let (mut h, _) = harness();
        let e = &mut h.state_mut().engine;
        e.execute("track.new", &json!({"kind": "audio", "format": format, "name": "Side"})).unwrap();
        let track = e.session().tracks.iter().find(|t| t.name == "Side").unwrap().id;
        e.execute("mix.insert", &json!({"track": track.0, "slot": SLOT, "plugin": "cleanq"})).unwrap();
        let band = json!({"b01_on": q::ON_ACTIVE, "b01_gain": 9.0, "b01_place": place});
        e.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": band})).unwrap();
        h.state_mut().ui.plugin_windows = vec![(track, SLOT)];
        h.run_steps(4);
        sum_height(&h)
    };
    let stereo = drawn("stereo", q::PLACE_SIDE);
    assert!(stereo > 20.0, "the Side band bends the sum on a stereo track ({stereo} points)");
    let mono = drawn("mono", q::PLACE_SIDE);
    assert!(mono < 1.0, "the same band leaves the sum flat on a mono track ({mono} points)");
    // The mono graph still draws what does play there.
    let heard = drawn("mono", q::PLACE_STEREO);
    assert!(heard > 20.0, "a Stereo band bends the sum on a mono track ({heard} points)");
}

/// CleanQ's window is its editor alone: the generic parameter rows other plugins show (Output,
/// Phase Invert, Solo Band, the per-band list) are not drawn under it. Another plugin keeps them.
#[test]
fn the_window_shows_only_the_editor() {
    let (mut h, track) = harness();
    let other = SLOT - 1;
    h.state_mut().engine.execute("mix.insert", &json!({"track": track.0, "slot": other, "plugin": "auto_pan"})).unwrap();
    h.state_mut().ui.plugin_windows.push((track, other));
    h.run_steps(3);
    // `get_by` also fails unless exactly one such window is open.
    // A row can carry its label on more than one node (its name and its control), so any count.
    let rows_in = |h: &Harness<'_, SoundApp>, name: &str| {
        // A plugin window's title is "place · plugin · role".
        let w = h.get_by(|n| n.role() == Role::Window && n.label().is_some_and(|l| l.contains(&format!(" · {name} · "))));
        ["Output", "Phase Invert", "Solo Band", "Band 1 Freq"].into_iter().filter(|l| w.query_all_by_label(l).next().is_some()).count()
    };
    assert_eq!(rows_in(&h, "CleanQ"), 0, "no generic rows under CleanQ's editor");
    assert!(rows_in(&h, "Auto Pan") > 0, "another plugin's window keeps its parameter list");
}

/// The plugin parameters of `track` that have a lane with points, by id.
fn plugin_lanes(h: &Harness<'_, SoundApp>, track: TrackId) -> Vec<String> {
    let lanes = &h.state().engine.session().track(track).unwrap().automation;
    lanes
        .iter()
        .filter(|l| !l.points.is_empty())
        .filter_map(|l| match &l.param {
            soundcraft_model::AutoParam::Plugin { slot, param } if usize::from(*slot) == SLOT => Some(param.clone()),
            _ => None,
        })
        .collect()
}

/// A node dragged while the track is in Touch writes the lanes of what it moved, in CleanQ's own
/// editor as in any plugin window: a drag sideways moves the frequency and leaves the gain, the
/// solo and every other parameter without a lane. A band added writes none.
#[test]
fn dragging_a_node_in_touch_writes_the_lane_of_what_moved() {
    let (mut h, track) = harness();
    let name = h.state().engine.session().track(track).unwrap().name.clone();
    h.state_mut().run("mix.automation_mode", json!({"tracks": [name], "mode": "touch"})).unwrap();
    h.state_mut().run("transport.play", json!({})).unwrap();
    h.run_steps(4);
    // Not a hand: a new band sets several values at once.
    let empty = graph(&h).center() + vec2(200.0, 0.0);
    double_click_at(&mut h, empty);
    h.run_steps(4);
    h.state_mut().advance_test_clock(std::time::Duration::from_millis(100));
    h.run_steps(4);
    assert!(plugin_lanes(&h, track).is_empty(), "{:?}", plugin_lanes(&h, track));
    let at = node(&h, 1).center();
    drag(&mut h, at, vec2(80.0, 0.0), Modifiers::NONE);
    h.state_mut().advance_test_clock(std::time::Duration::from_millis(100));
    h.run_steps(4);
    assert_eq!(plugin_lanes(&h, track), vec!["b01_freq".to_string()]);
}

/// Space with the CleanQ band card's Slope list focused plays without opening the slope list.
#[test]
fn space_with_slope_focused_plays_without_opening_the_slope_list() {
    let (mut h, track) = harness();
    let at = node(&h, 1).center();
    click_at(&mut h, at, PointerButton::Primary);
    h.get_by_role_and_label(Role::RadioButton, "High Cut").click();
    h.run_steps(3);
    let before = params(&h, track);
    let slope = h.get_by_role_and_label(Role::ComboBox, "Slope");
    assert_eq!(slope.rect().height(), h.get_by_label("Freq").rect().height());
    assert!(
        h.output()
            .shapes
            .iter()
            .any(|s| { matches!(&s.shape, Shape::Text(t) if t.galley.text() == "12 dB/oct" && !t.galley.elided && t.galley.rows.len() == 1) }),
        "the cut slope fits in a single line"
    );
    slope.focus();
    h.run_steps(2);
    h.key_press(Key::Space);
    h.run_steps(3);
    assert!(h.state().is_playing(), "Space starts playback from the focused Slope list");
    assert!(!egui::Popup::is_any_open(&h.ctx), "Space must not open the Slope list");
    assert_eq!(params(&h, track), before);
    h.get_by_label("Slope").click();
    h.run_steps(2);
    assert!(h.ctx.any_popup_open());
    let trigger = h.get_by_label("Slope").rect();
    let choices = soundcraft_dsp::plugin_info("cleanq").unwrap().param("b01_slope").unwrap().choices;
    let left: Vec<_> = choices
        .iter()
        .map(|&label| {
            h.output()
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == label && !trigger.contains(t.visual_bounding_rect().center()) => {
                        Some(t.pos.x + t.galley.rect.left())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing slope row {label}"))
        })
        .collect();
    assert!(left.iter().all(|x| (x - left[0]).abs() < 0.5), "slope rows share their left edge: {left:?}");
    h.get_by_label("24 dB/oct").click();
    h.run_steps(2);
    assert_eq!(params(&h, track)["b01_slope"], 3.0);
}
