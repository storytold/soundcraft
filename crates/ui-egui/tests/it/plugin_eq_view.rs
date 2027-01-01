//! The EQ's response plot in its plugin window: each band's node edits that band's parameters and
//! nothing else, through `mix.insert_params` (the command presets use), as one undo step per gesture.

use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp};
use std::collections::BTreeMap;

const SLOT: usize = 4;

/// The demo session with EQ 7-Band in a free insert slot of its first track and that slot's window open.
fn harness() -> (Harness<'static, SoundApp>, TrackId) {
    harness_at(0.25)
}

/// [`harness`] with `step` seconds between frames.
fn harness_at(step: f32) -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let track = app.engine.session().tracks[0].id;
    app.engine.execute("mix.insert", &json!({"track": track.0, "slot": SLOT, "plugin": "eq_7band"})).unwrap();
    app.ui.plugin_windows = vec![(track, SLOT)];
    let mut h = Harness::builder()
        .with_step_dt(step)
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1600.0, 1000.0))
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

/// The EQ's stored parameters, defaults filled in.
fn params(h: &Harness<'_, SoundApp>, track: TrackId) -> BTreeMap<&'static str, f32> {
    let session = h.state().engine.session();
    let insert = session.track(track).and_then(|t| t.mixer.inserts[SLOT].clone()).unwrap();
    let info = soundcraft_dsp::plugin_info("eq_7band").unwrap();
    info.params.iter().map(|p| (p.id, insert.params.get(p.id).copied().unwrap_or(p.default))).collect()
}

/// The ids whose values differ between `a` and `b`.
fn changed(a: &BTreeMap<&'static str, f32>, b: &BTreeMap<&'static str, f32>) -> Vec<&'static str> {
    a.iter().filter(|(id, v)| b.get(*id).is_none_or(|w| (*v - w).abs() > 1e-6)).map(|(id, _)| *id).collect()
}

/// The hit square of the node named `label` (the band's panel below shows the same name).
fn node(h: &Harness<'_, SoundApp>, label: &str) -> Rect {
    h.get_by_role_and_label(Role::Group, label).rect()
}

fn pointer(h: &mut Harness<'_, SoundApp>, pos: Pos2, pressed: bool) {
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    h.run_steps(1);
}

fn move_to(h: &mut Harness<'_, SoundApp>, pos: Pos2) {
    h.event(Event::PointerMoved(pos));
    h.run_steps(1);
}

/// Drags the node named `label` by `by` in eight steps.
fn drag(h: &mut Harness<'_, SoundApp>, label: &str, by: egui::Vec2) {
    let from = node(h, label).center();
    move_to(h, from);
    pointer(h, from, true);
    for i in 1..=8 {
        move_to(h, from + by * (i as f32 / 8.0));
    }
    pointer(h, from + by, false);
    h.run_steps(2);
}

#[test]
fn dragging_a_band_moves_its_frequency_and_gain_and_nothing_else() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    let steps = h.state().engine.undo_history().len();
    drag(&mut h, "LMF", vec2(60.0, -50.0));
    let after = params(&h, track);
    assert_eq!(changed(&before, &after), vec!["low_mid_freq", "low_mid_gain"], "{before:?}\n{after:?}");
    assert!(after["low_mid_freq"] > before["low_mid_freq"] && after["low_mid_gain"] > before["low_mid_gain"], "{after:?}");
    // The whole drag is one undo step, and undoing it puts both values back.
    assert_eq!(h.state().engine.undo_history().len(), steps + 1);
    h.state_mut().engine.undo();
    assert!(changed(&before, &params(&h, track)).is_empty());
}

/// An automation pass and what is dragged during it are one undo step.
#[test]
fn a_band_dragged_during_an_automation_pass_joins_its_undo_step() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    h.state_mut().run("mix.automation_mode", json!({"tracks": [track.0], "mode": "write"})).unwrap();
    let steps = h.state().engine.undo_history().len();
    h.state_mut().run("transport.play", json!({})).unwrap();
    h.run_steps(5);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1, "the pass writes automation");
    drag(&mut h, "LMF", vec2(60.0, -50.0));
    assert_eq!(changed(&before, &params(&h, track)), vec!["low_mid_freq", "low_mid_gain"]);
    h.run_steps(5);
    h.state_mut().run("transport.stop", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1);
}

/// Escape while a node drag is held restores both parameters and removes only that gesture's undo step.
#[test]
fn escape_cancels_a_held_band_drag_without_adding_an_undo_step() {
    for return_to_start in [false, true] {
        let (mut h, track) = harness();
        h.state_mut().engine.execute("options.link_timeline_edit", &json!({"value": false})).unwrap();
        let before = params(&h, track);
        let steps = h.state().engine.undo_history().len();
        let from = node(&h, "LMF").center();
        move_to(&mut h, from);
        pointer(&mut h, from, true);
        for i in 1..=5 {
            move_to(&mut h, from + vec2(60.0, -50.0) * (i as f32 / 8.0));
        }
        if return_to_start {
            move_to(&mut h, from);
            assert!(changed(&before, &params(&h, track)).is_empty(), "the node returned to its starting values");
        } else {
            assert_eq!(changed(&before, &params(&h, track)), vec!["low_mid_freq", "low_mid_gain"]);
        }
        assert_eq!(h.state().engine.undo_history().len(), steps + 1);
        let selections = (soundcraft_time::Range::point(12_345), soundcraft_time::Range::new(20_000, 30_000));
        let edit = &mut h.state_mut().engine.session_mut().edit;
        (edit.selection, edit.timeline_selection) = selections;
        h.state_mut().engine.execute("view.waveform_zoom", &json!({"value": 3.0})).unwrap();
        h.state_mut().engine.execute("view.zoom_set", &json!({"samples_per_px": 512.0})).unwrap();
        h.state_mut().engine.execute("view.zoom_preset", &json!({"preset": 2, "store": true})).unwrap();
        let zoom = h.state().engine.session().edit.zoom;
        h.key_press(egui::Key::Escape);
        h.run_steps(1);
        assert!(changed(&before, &params(&h, track)).is_empty());
        let edit = &h.state().engine.session().edit;
        assert_eq!((edit.selection, edit.timeline_selection), selections, "cancelling the EQ drag must retain independent selections");
        assert_eq!(h.state().engine.session().edit.zoom, zoom, "cancelling must retain independent view state");
        assert_eq!(h.state().engine.undo_history().len(), steps, "cancelling the drag must restore history");
    }
}

#[test]
fn escape_after_intervening_edits_restores_the_band_and_keeps_the_edits() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    let from = node(&h, "LMF").center();
    move_to(&mut h, from);
    pointer(&mut h, from, true);
    move_to(&mut h, from + vec2(40.0, -35.0));
    let intermediate = params(&h, track);
    assert_eq!(changed(&before, &intermediate), vec!["low_mid_freq", "low_mid_gain"]);

    h.state_mut().engine.execute("mix.insert_param", &json!({"track": track.0, "slot": SLOT, "param": "high_mid_q", "value": 1.5})).unwrap();
    move_to(&mut h, from + vec2(60.0, -50.0));
    let resumed = params(&h, track);
    assert_ne!(resumed["low_mid_freq"], intermediate["low_mid_freq"], "the drag must move after the intervening command");
    h.key_press(egui::Key::Escape);
    h.run_steps(1);

    let after = params(&h, track);
    assert_eq!(changed(&before, &after), vec!["high_mid_q"]);
    assert!((after["high_mid_q"] - 1.5).abs() <= f32::EPSILON);
}

#[test]
fn a_pass_filter_node_moves_only_its_frequency() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    drag(&mut h, "LC, Off", vec2(80.0, -80.0));
    assert_eq!(changed(&before, &params(&h, track)), vec!["hpf_freq"]);
}

#[test]
fn the_arrow_keys_move_a_focused_node() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    h.get_by_role_and_label(Role::Group, "MF").focus();
    h.run_steps(2);
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(2);
    let right = params(&h, track);
    assert_eq!(changed(&before, &right), vec!["mid_freq"]);
    assert!(right["mid_freq"] > before["mid_freq"]);
    h.key_press(egui::Key::ArrowUp);
    h.run_steps(2);
    let up = params(&h, track);
    assert_eq!(changed(&right, &up), vec!["mid_gain"]);
    assert!(up["mid_gain"] > right["mid_gain"]);
}

/// A click arms the node for the wheel (the shared widgets take the wheel only after a press, so scrolling past
/// one changes nothing); then the wheel turns the band's Q and nothing else.
#[test]
fn the_wheel_over_a_clicked_node_turns_its_q() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    let at = node(&h, "HMF").center();
    move_to(&mut h, at);
    pointer(&mut h, at, true);
    pointer(&mut h, at, false);
    assert!(changed(&before, &params(&h, track)).is_empty(), "a click moved the node");
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, 1.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(2);
    let after = params(&h, track);
    assert_eq!(changed(&before, &after), vec!["high_mid_q"]);
}

/// One wheel notch where the pointer is.
fn wheel(h: &mut Harness<'_, SoundApp>) {
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, 1.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(2);
}

/// Clicks the node named `label` without moving it.
fn click(h: &mut Harness<'_, SoundApp>, label: &str) {
    let at = node(h, label).center();
    move_to(h, at);
    pointer(h, at, true);
    pointer(h, at, false);
}

/// Presses on the node named `label` and drags it through `path` (offsets from where it started), one
/// pass a point, without letting go. Returns where the pointer is.
fn hold_drag(h: &mut Harness<'_, SoundApp>, label: &str, path: &[egui::Vec2]) -> Pos2 {
    let from = node(h, label).center();
    move_to(h, from);
    pointer(h, from, true);
    let mut at = from;
    for by in path {
        at = from + *by;
        move_to(h, at);
    }
    at
}

/// A drag let go where it began puts the band back and leaves the history as it was: no undo step, and Redo kept.
/// Let go anywhere else it is one step, and Undo takes it back whole.
#[test]
fn a_drag_let_go_where_it_began_leaves_the_history_alone() {
    let (mut h, track) = harness();
    let set = |h: &mut Harness<'_, SoundApp>, q: f32| {
        h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"mid_q": q}})).unwrap();
    };
    set(&mut h, 2.0);
    set(&mut h, 3.0);
    h.state_mut().engine.undo();
    h.run_steps(2);
    let (before, history) = (params(&h, track), h.state().engine.undo_history());
    let away = [vec2(30.0, -25.0), vec2(60.0, -50.0)];
    let at = hold_drag(&mut h, "LMF", &[away[0], away[1], away[0], vec2(0.0, 0.0)]);
    pointer(&mut h, at, false);
    h.run_steps(2);
    assert!(changed(&before, &params(&h, track)).is_empty(), "{:?}", params(&h, track));
    assert_eq!(h.state().engine.undo_history(), history);
    assert!(h.state().engine.can_redo(), "Redo is kept");

    let at = hold_drag(&mut h, "LMF", &away);
    pointer(&mut h, at, false);
    h.run_steps(2);
    assert_eq!(changed(&before, &params(&h, track)), ["low_mid_freq", "low_mid_gain"]);
    assert_eq!(h.state().engine.undo_history().len(), history.len() + 1);
    h.state_mut().engine.undo();
    assert!(changed(&before, &params(&h, track)).is_empty());
}

/// A band stored between two points of the drag's grid goes back to exactly where it was, with no undo step.
#[test]
fn a_drag_let_go_where_it_began_restores_a_band_off_the_drag_grid() {
    let (mut h, track) = harness();
    // The last two are halfway between grid points, where the plot can land on either.
    for (freq, gain) in [(250.25, 3.27), (250.5, 3.25), (333.5, -4.75)] {
        let off_grid = json!({"low_mid_freq": freq, "low_mid_gain": gain});
        h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": off_grid})).unwrap();
        h.run_steps(2);
        let (before, history) = (params(&h, track), h.state().engine.undo_history());
        let at = hold_drag(&mut h, "LMF", &[vec2(30.0, -25.0), vec2(0.0, 0.0)]);
        pointer(&mut h, at, false);
        h.run_steps(2);
        assert!(changed(&before, &params(&h, track)).is_empty(), "{:?}", params(&h, track));
        assert_eq!(h.state().engine.undo_history(), history);
    }
}

/// An edit from elsewhere in the middle of a drag keeps its own undo step when the drag is let go where it began.
#[test]
fn a_drag_let_go_where_it_began_keeps_an_edit_made_during_it() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    let at = hold_drag(&mut h, "LMF", &[vec2(30.0, -25.0)]);
    let dragged = params(&h, track);
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"mid_q": 2.0}})).unwrap();
    let start = at - vec2(30.0, -25.0);
    move_to(&mut h, at + vec2(10.0, 0.0));
    move_to(&mut h, start);
    pointer(&mut h, start, false);
    h.run_steps(2);
    assert_eq!(changed(&before, &params(&h, track)), ["mid_q"]);
    h.state_mut().engine.undo();
    assert_eq!(changed(&dragged, &params(&h, track)), ["mid_q"], "the way back is a step of its own");
    h.state_mut().engine.undo();
    assert!(changed(&dragged, &params(&h, track)).is_empty(), "the edit is a step of its own");
}

/// A drag held at a band's end changes nothing, so it leaves no undo step behind.
#[test]
fn a_drag_held_at_a_bands_end_adds_no_undo_step() {
    let (mut h, track) = harness();
    let end = soundcraft_dsp::plugin_info("eq_7band").and_then(|info| info.param("hpf_freq")).unwrap().max;
    h.state_mut()
        .engine
        .execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"hpf_freq": end, "high_shelf_freq": 16000.0}}))
        .unwrap();
    h.run_steps(2);
    let before = params(&h, track);
    let steps = h.state().engine.undo_history().len();
    drag(&mut h, "LC, Off", vec2(80.0, 0.0));
    assert!(changed(&before, &params(&h, track)).is_empty());
    assert_eq!(h.state().engine.undo_history().len(), steps, "{:?}", h.state().engine.undo_history());
}

/// Turns of the wheel over one node are one undo step until the pointer leaves it.
#[test]
fn leaving_a_node_ends_its_wheel_undo_step() {
    let (mut h, track) = harness();
    let steps = h.state().engine.undo_history().len();
    click(&mut h, "HMF");
    wheel(&mut h);
    wheel(&mut h);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1, "two notches in a row are one step");
    let away = node(&h, "HMF").center() + vec2(0.0, 200.0);
    move_to(&mut h, away);
    h.run_steps(2);
    click(&mut h, "HMF");
    wheel(&mut h);
    assert_eq!(h.state().engine.undo_history().len(), steps + 2);
    h.state_mut().engine.undo();
    let once = params(&h, track)["high_mid_q"];
    h.state_mut().engine.undo();
    assert!(params(&h, track)["high_mid_q"] < once, "the first step's notches stay apart from the second's");
}

/// A band's switch shows in its node's name, not only in the ring's shade.
#[test]
fn a_switched_off_band_says_so_in_its_name() {
    let (mut h, track) = harness();
    assert!(h.query_by_role_and_label(Role::Group, "LC, Off").is_some());
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"hpf_on": 1.0}})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_role_and_label(Role::Group, "LC").is_some(), "the switched-on band drops the word");
    assert!(h.query_by_role_and_label(Role::Group, "LC, Off").is_none());
}

/// The bands' short names on the graph stay apart and inside it at the default settings, where two bands are close.
#[test]
fn the_bands_names_do_not_run_into_each_other() {
    fn texts(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| texts(shape, out)),
            egui::Shape::Text(text) => out.push((text.galley.text().to_owned(), text.visual_bounding_rect())),
            _ => {}
        }
    }
    let (h, _) = harness();
    let mut painted = Vec::new();
    h.output().shapes.iter().for_each(|s| texts(&s.shape, &mut painted));
    let names = ["LC, Off", "LF", "LMF", "MF", "HMF", "HF", "HC, Off"].map(|name| {
        let hit = node(&h, name);
        // The text drawn in the middle of the band's hit square.
        painted.iter().find(|(_, rect)| rect.center().distance(hit.center()) < 2.0).unwrap_or_else(|| panic!("{name} is drawn")).1
    });
    let graph = h.get_by_role_and_label(Role::Group, "Frequency response").rect();
    for (i, name) in names.iter().enumerate() {
        assert!(graph.contains_rect(*name), "name {} stays inside the graph: {name:?} in {graph:?}", i + 1);
        assert!(names[i + 1..].iter().all(|other| !other.intersects(*name)), "name {} runs into another: {names:?}", i + 1);
    }
}

/// A place just inside the edge of the disc drawn for the band `name`, on its left (`side` -1) or its right (1).
fn disc_edge(h: &Harness<'_, SoundApp>, name: &str, side: f32) -> Pos2 {
    fn discs(shape: &egui::Shape, out: &mut Vec<(Pos2, f32)>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| discs(shape, out)),
            egui::Shape::Circle(c) if c.fill != egui::Color32::TRANSPARENT => out.push((c.center, c.radius)),
            _ => {}
        }
    }
    let at = node(h, name).center();
    let mut painted = Vec::new();
    h.output().shapes.iter().for_each(|s| discs(&s.shape, &mut painted));
    // The band's own disc is painted last, inside the ring that parts it from the curve.
    let radius = painted.iter().rfind(|(center, _)| center.distance(at) < 2.0).expect(name).1;
    at + vec2(side * (radius - 1.0), 0.0)
}

/// Every band's disc can be dragged from just inside its edge on either side, not only from its middle, as one undo step.
#[test]
fn a_band_is_dragged_from_anywhere_on_its_disc() {
    let bands = [("LC", "hpf_freq"), ("LF", "low_shelf_freq"), ("LMF", "low_mid_freq"), ("MF", "mid_freq")];
    let bands = bands.into_iter().chain([("HMF", "high_mid_freq"), ("HF", "high_shelf_freq"), ("HC", "lpf_freq")]);
    for (name, freq) in bands {
        for side in [-1.0, 1.0] {
            let (mut h, track) = harness();
            // Apart from each other, so no disc lies over the one dragged.
            let set = json!({"hpf_on": 1.0, "hpf_freq": 40.0, "lpf_on": 1.0, "lpf_freq": 14000.0, "high_shelf_freq": 7000.0});
            h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": set})).unwrap();
            h.run_steps(3);
            let before = params(&h, track);
            let steps = h.state().engine.undo_history().len();
            let from = disc_edge(&h, name, side);
            move_to(&mut h, from);
            pointer(&mut h, from, true);
            for i in 1..=5 {
                move_to(&mut h, from + vec2(6.0 * i as f32, 0.0));
            }
            pointer(&mut h, from + vec2(30.0, 0.0), false);
            h.run_steps(2);
            let after = params(&h, track);
            assert_eq!(changed(&before, &after), [freq], "{name}, side {side}");
            assert!(after[freq] > before[freq], "{name} follows the pointer to the right");
            assert_eq!(h.state().engine.undo_history().len(), steps + 1, "{name}, side {side}");
        }
    }
}

/// Escape, the wheel and a double click do at the edge of a disc what they do at its middle.
#[test]
fn a_discs_edge_answers_like_its_middle() {
    let (mut h, track) = harness_at(1.0 / 60.0);
    let before = params(&h, track);
    let steps = h.state().engine.undo_history().len();
    let from = disc_edge(&h, "LMF", 1.0);
    move_to(&mut h, from);
    pointer(&mut h, from, true);
    for i in 1..=5 {
        move_to(&mut h, from + vec2(8.0, -6.0) * i as f32);
    }
    assert_eq!(changed(&before, &params(&h, track)), ["low_mid_freq", "low_mid_gain"]);
    h.key_press(egui::Key::Escape);
    h.run_steps(1);
    pointer(&mut h, from + vec2(40.0, -30.0), false);
    h.run_steps(2);
    assert!(changed(&before, &params(&h, track)).is_empty(), "Escape puts the band back");
    assert_eq!(h.state().engine.undo_history().len(), steps);
    assert!(h.state().ui.plugin_windows.contains(&(track, SLOT)), "Escape ends the drag, not the window");

    // Long enough after the press above not to count as a click with it.
    h.run_steps(60);
    let edge = disc_edge(&h, "LMF", 1.0);
    move_to(&mut h, edge);
    pointer(&mut h, edge, true);
    pointer(&mut h, edge, false);
    wheel(&mut h);
    let turned = params(&h, track);
    assert_eq!(changed(&before, &turned), ["low_mid_q"]);
    for pressed in [true, false, true, false] {
        pointer(&mut h, edge, pressed);
    }
    h.run_steps(2);
    assert_eq!(changed(&turned, &params(&h, track)), ["low_mid_on"]);
}

/// Scrolling past a band's disc changes nothing until the band was pressed, at its edge as at its middle.
#[test]
fn the_wheel_over_a_band_not_pressed_changes_nothing() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    for at in [node(&h, "LMF").center(), disc_edge(&h, "LMF", 1.0)] {
        move_to(&mut h, at);
        wheel(&mut h);
        assert!(changed(&before, &params(&h, track)).is_empty(), "at {at:?}");
    }
}

/// Closing the window while a disc is dragged by its edge ends the drag where it is: opening it again moves nothing, and
/// the next drag is a step of its own.
#[test]
fn a_drag_cut_off_by_closing_the_window_stays_where_it_was_left() {
    let (mut h, track) = harness();
    let steps = h.state().engine.undo_history().len();
    let from = disc_edge(&h, "LMF", 1.0);
    move_to(&mut h, from);
    pointer(&mut h, from, true);
    for i in 1..=5 {
        move_to(&mut h, from + vec2(8.0, -6.0) * i as f32);
    }
    let left = params(&h, track);
    h.state_mut().ui.plugin_windows.clear();
    h.run_steps(2);
    pointer(&mut h, from + vec2(40.0, -30.0), false);
    h.state_mut().ui.plugin_windows = vec![(track, SLOT)];
    h.run_steps(4);
    assert!(changed(&left, &params(&h, track)).is_empty(), "the band moved by itself");
    assert_eq!(h.state().engine.undo_history().len(), steps + 1);
    let from = disc_edge(&h, "LMF", 1.0);
    move_to(&mut h, from);
    pointer(&mut h, from, true);
    for i in 1..=5 {
        move_to(&mut h, from + vec2(-6.0 * i as f32, 0.0));
    }
    pointer(&mut h, from + vec2(-30.0, 0.0), false);
    h.run_steps(2);
    assert_eq!(h.state().engine.undo_history().len(), steps + 2);
    h.state_mut().engine.undo();
    assert!(changed(&left, &params(&h, track)).is_empty(), "undo goes back to where the first drag was left");
}

/// A disc dragged by its edge along one axis keeps its value on the other to the bit, and one brought back to where it
/// was pressed has both values it had.
#[test]
fn a_drag_by_the_edge_changes_only_what_moved() {
    // Gains and frequencies a position on the screen can't give exactly.
    for (gain, freq) in [(3.3, 431.7), (-7.1, 299.9), (0.7, 613.3)] {
        let (mut h, track) = harness();
        let set = json!({"low_mid_gain": gain, "low_mid_freq": freq});
        h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": set})).unwrap();
        h.run_steps(3);
        let before = params(&h, track);
        let steps = h.state().engine.undo_history().len();
        let from = disc_edge(&h, "LMF", 1.0);
        move_to(&mut h, from);
        pointer(&mut h, from, true);
        for x in [10.0, 25.0, 40.0] {
            move_to(&mut h, from + vec2(x, 0.0));
        }
        let across = params(&h, track);
        assert!(across["low_mid_freq"] > before["low_mid_freq"]);
        assert_eq!(across["low_mid_gain"].to_bits(), before["low_mid_gain"].to_bits());
        move_to(&mut h, from + vec2(20.0, 15.0));
        move_to(&mut h, from);
        pointer(&mut h, from, false);
        h.run_steps(2);
        assert_eq!(params(&h, track), before);
        assert_eq!(h.state().engine.undo_history().len(), steps, "a drag let go where it began leaves no step");
    }
}

/// A disc dragged by its edge along one axis leaves a change made to the other from elsewhere in the meantime as it is.
#[test]
fn a_drag_by_the_edge_keeps_a_change_made_to_the_axis_it_did_not_move() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    let from = disc_edge(&h, "LMF", 1.0);
    move_to(&mut h, from);
    pointer(&mut h, from, true);
    for y in [-10.0, -20.0] {
        move_to(&mut h, from + vec2(0.0, y));
    }
    let up = params(&h, track);
    assert_eq!(changed(&before, &up), ["low_mid_gain"]);
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"low_mid_freq": 777.0}})).unwrap();
    for y in [-30.0, -40.0] {
        move_to(&mut h, from + vec2(0.0, y));
    }
    pointer(&mut h, from + vec2(0.0, -40.0), false);
    h.run_steps(2);
    let after = params(&h, track);
    assert_eq!(after["low_mid_freq"], 777.0, "{after:?}");
    assert!(after["low_mid_gain"] > up["low_mid_gain"], "the drag goes on along the axis it moves");
}

/// Escape puts back what a drag by the edge moved, and leaves a change made to the other axis from elsewhere as it is.
#[test]
fn escape_on_a_drag_by_the_edge_keeps_a_change_made_to_the_axis_it_did_not_move() {
    let (mut h, track) = harness_at(1.0 / 60.0);
    let before = params(&h, track);
    let from = disc_edge(&h, "LMF", 1.0);
    move_to(&mut h, from);
    pointer(&mut h, from, true);
    for y in [-10.0, -20.0, -30.0] {
        move_to(&mut h, from + vec2(0.0, y));
    }
    assert_eq!(changed(&before, &params(&h, track)), ["low_mid_gain"]);
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"low_mid_freq": 777.0}})).unwrap();
    h.key_press(egui::Key::Escape);
    h.run_steps(1);
    pointer(&mut h, from + vec2(0.0, -30.0), false);
    h.run_steps(2);
    let after = params(&h, track);
    assert_eq!(after["low_mid_freq"], 777.0, "{after:?}");
    assert_eq!(after["low_mid_gain"].to_bits(), before["low_mid_gain"].to_bits(), "the gain goes back");
}

/// A drag by the edge that began on an insert writes nothing to the one put in its place in the middle of the drag.
#[test]
fn a_drag_by_the_edge_writes_nothing_to_an_insert_put_in_its_place() {
    let (mut h, track) = harness();
    let from = disc_edge(&h, "LMF", 1.0);
    move_to(&mut h, from);
    pointer(&mut h, from, true);
    for x in [10.0, 20.0] {
        move_to(&mut h, from + vec2(x, 0.0));
    }
    h.state_mut().engine.execute("mix.insert", &json!({"track": track.0, "slot": SLOT, "plugin": "eq_7band"})).unwrap();
    h.run_steps(2);
    let fresh = params(&h, track);
    for x in [30.0, 40.0] {
        move_to(&mut h, from + vec2(x, 0.0));
    }
    pointer(&mut h, from + vec2(40.0, 0.0), false);
    h.run_steps(2);
    assert_eq!(params(&h, track), fresh);
}

/// A disc let go by its edge a pointer's width from where it was pressed has moved: the drag's own values are kept, not
/// rounded back to the start by the grid a node's drag lands on.
#[test]
fn a_drag_by_the_edge_let_go_a_little_from_where_it_began_is_kept() {
    let (mut h, track) = harness();
    let set = json!({"hpf_on": 1.0, "hpf_freq": 40.0});
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": set})).unwrap();
    h.run_steps(3);
    let before = params(&h, track);
    let steps = h.state().engine.undo_history().len();
    let from = disc_edge(&h, "LC", 1.0);
    move_to(&mut h, from);
    pointer(&mut h, from, true);
    for x in [8.0, 12.0, 1.0] {
        move_to(&mut h, from + vec2(x, 0.0));
    }
    pointer(&mut h, from + vec2(1.0, 0.0), false);
    h.run_steps(2);
    let after = params(&h, track);
    assert_eq!(changed(&before, &after), ["hpf_freq"], "{after:?}");
    assert!(after["hpf_freq"] > before["hpf_freq"]);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1);
}

/// The band the keyboard moves shows a ring round its disc on the graph, and the others none.
#[test]
fn a_focused_band_shows_a_ring_on_the_graph() {
    fn rings(shape: &egui::Shape, out: &mut Vec<Rect>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| rings(shape, out)),
            egui::Shape::Circle(c) if c.fill == egui::Color32::TRANSPARENT && !c.stroke.is_empty() => out.push(shape.visual_bounding_rect()),
            _ => {}
        }
    }
    // The widest ring round each band's node.
    let widest = |h: &Harness<'_, SoundApp>| {
        let mut painted = Vec::new();
        h.output().shapes.iter().for_each(|s| rings(&s.shape, &mut painted));
        ["LMF", "HMF"].map(|name| {
            let at = node(h, name).center();
            painted.iter().filter(|ring| ring.center().distance(at) < 2.0).map(Rect::width).fold(0.0, f32::max)
        })
    };
    let (mut h, _) = harness();
    let before = widest(&h);
    h.get_by_role_and_label(Role::Group, "LMF").focus();
    h.run_steps(3);
    let after = widest(&h);
    assert!(after[0] > before[0] + 2.0, "{before:?} {after:?}");
    assert_eq!(after[1], before[1]);
}

/// Every parameter has its control in the window, none over another or cut off, with the low cut at the left end of the
/// bands and the high cut at the right. A cut has a slope as a filter and a Q as a notch.
#[test]
fn every_parameter_is_on_show_low_cut_on_the_left_and_high_cut_on_the_right() {
    let (mut h, track) = harness();
    let info = soundcraft_dsp::plugin_info("eq_7band").unwrap();
    for notch in [false, true] {
        let types = json!({"hpf_type": f32::from(notch), "lpf_type": f32::from(notch)});
        h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": types})).unwrap();
        h.run_steps(3);
        let area = h.ctx.memory(|m| m.area_rect(egui::Id::unique(("plugin", track.0, SLOT)))).unwrap();
        let mut controls = Vec::new();
        for p in info.params {
            let hidden = if notch { ["hpf_slope", "lpf_slope"] } else { ["hpf_q", "lpf_q"] };
            if hidden.contains(&p.id) {
                assert!(h.query_all_by(|n| n.label().is_some_and(|l| l.contains(p.name))).next().is_none(), "{} has no effect now", p.name);
            } else if p.unit == soundcraft_dsp::Unit::Toggle {
                controls.push((p.name.to_string(), h.get_by_role_and_label(Role::CheckBox, p.name).rect()));
            } else if p.choices.is_empty() {
                controls.push((p.name.to_string(), h.get_by_role_and_label(Role::Slider, p.name).rect()));
                controls.push((format!("{} value", p.name), h.get_by_role_and_label(Role::SpinButton, p.name).rect()));
            } else {
                for choice in p.choices {
                    let name = format!("{choice}, {}", p.name);
                    controls.push((name.clone(), h.get_by_role_and_label(Role::RadioButton, &name).rect().shrink(0.1)));
                }
            }
        }
        for (i, (name, rect)) in controls.iter().enumerate() {
            assert!(area.contains_rect(*rect), "{name} is cut off: {rect:?} in {area:?}");
            for (other, r) in &controls[i + 1..] {
                assert!(!r.intersects(*rect), "{name} lies over {other}");
            }
        }
        let x = |name: &str| h.get_by_role_and_label(Role::Slider, name).rect().center().x;
        let bands = ["Low Cut Freq", "LF Gain", "LMF Gain", "MF Gain", "HMF Gain", "HF Gain", "High Cut Freq"].map(x);
        assert!(bands.windows(2).all(|w| w[0] < w[1]), "the bands run low to high from the left: {bands:?}");
    }
}

/// A shelf's Q stops where the shelf would start to ring, on its knob and under the wheel; as a bell the same band goes on.
#[test]
fn a_shelfs_q_stops_lower_than_a_bells() {
    let (mut h, track) = harness();
    let q = |h: &Harness<'_, SoundApp>| params(h, track)["low_shelf_q"];
    let most = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Slider, "LF Q").accesskit_node().max_numeric_value().unwrap();
    let set = |h: &mut Harness<'_, SoundApp>, params: serde_json::Value| {
        h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": params})).unwrap();
        h.run_steps(3);
    };
    set(&mut h, json!({"low_shelf_type": 1.0, "low_shelf_q": 8.0, "low_shelf_freq": 700.0}));
    let bell = most(&h);
    set(&mut h, json!({"low_shelf_type": 0.0}));
    assert!(most(&h) < bell, "a shelf's knob ends sooner");
    assert_eq!(q(&h), 8.0, "choosing the shelf keeps the bell's Q");
    click(&mut h, "LF");
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, -1.0),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(3);
    assert!(f64::from(q(&h)) < most(&h), "one notch down narrows from what the shelf counts, not from the bell's: {}", q(&h));
}

/// A cut's switch and slope each change their own parameter in one undo step, by pointer and by keyboard.
#[test]
fn a_cuts_switch_and_slope_are_undo_steps_of_their_own() {
    let (mut h, track) = harness();
    let start = params(&h, track);
    let steps = h.state().engine.undo_history().len();
    let switch = h.get_by_role_and_label(Role::CheckBox, "Low Cut").rect().center();
    move_to(&mut h, switch);
    pointer(&mut h, switch, true);
    pointer(&mut h, switch, false);
    h.run_steps(2);
    assert_eq!(changed(&start, &params(&h, track)), ["hpf_on"]);
    h.get_by_role_and_label(Role::RadioButton, "24 dB/oct, Low Cut Slope").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert_eq!(changed(&start, &params(&h, track)), ["hpf_on", "hpf_slope"]);
    assert_eq!(h.state().engine.undo_history().len(), steps + 2);
}

/// A switch clicked while an automation pass writes is part of the pass's undo step, as a dragged band is.
#[test]
fn a_switch_clicked_during_an_automation_pass_joins_its_undo_step() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    h.state_mut().run("mix.automation_mode", json!({"tracks": [track.0], "mode": "write"})).unwrap();
    let steps = h.state().engine.undo_history().len();
    h.state_mut().run("transport.play", json!({})).unwrap();
    h.run_steps(5);
    let at = h.get_by_role_and_label(Role::CheckBox, "LMF On").rect().center();
    move_to(&mut h, at);
    pointer(&mut h, at, true);
    pointer(&mut h, at, false);
    h.run_steps(5);
    h.state_mut().run("transport.stop", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(changed(&before, &params(&h, track)), ["low_mid_on"]);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1);
}

/// The arrow keys turn a focused knob, a smaller step with Ctrl held, and leave the focus on it; a double click returns
/// it to its default.
#[test]
fn a_knob_turns_by_keyboard_and_a_double_click_resets_it() {
    // Frames as short as a screen's, so two clicks in a row are a double click.
    let (mut h, track) = harness_at(1.0 / 60.0);
    let start = params(&h, track);
    let gain = |h: &Harness<'_, SoundApp>| params(h, track)["mid_gain"];
    h.get_by_role_and_label(Role::Slider, "MF Gain").focus();
    h.run_steps(2);
    h.key_press(egui::Key::ArrowUp);
    h.run_steps(2);
    let step = gain(&h);
    assert!(step > 0.0, "Up turns it up");
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::ArrowRight);
    h.run_steps(2);
    let fine = gain(&h) - step;
    assert!(fine > 0.0 && fine < step / 2.0, "Ctrl makes the step smaller: {fine} against {step}");
    for _ in 0..3 {
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(2);
    }
    assert!(gain(&h) < 0.0, "Down turns it down");
    assert_eq!(changed(&start, &params(&h, track)), ["mid_gain"]);
    let knob = h.get_by_role_and_label(Role::Slider, "MF Gain");
    assert!(knob.is_focused(), "the arrow keys left the knob");
    let at = knob.rect().center();
    move_to(&mut h, at);
    for pressed in [true, false, true, false] {
        pointer(&mut h, at, pressed);
    }
    h.run_steps(2);
    assert_eq!(changed(&start, &params(&h, track)), Vec::<&str>::new());
}

/// A disc at the graph's top edge leaves the buttons above the graph their whole height.
#[test]
fn a_disc_at_the_edge_of_the_graph_takes_no_click_from_a_button_above_it() {
    let (mut h, track) = harness();
    let plot = h.get_by_role_and_label(Role::Group, "Frequency response").rect();
    let above = |r: &Rect| plot.x_range().contains(r.center().x) && r.bottom() <= plot.top();
    let button = h.query_all_by_label("B, Compare settings").map(|button| button.rect()).rfind(above).unwrap();
    // The band whose disc is among the widest, at the top of the graph and right under the button.
    let inner = node(&h, "HMF").width() / 2.0;
    let share = (button.center().x - plot.left() - inner) / (plot.width() - 2.0 * inner);
    let set = json!({"high_mid_freq": 20.0 * 1000f32.powf(share), "high_mid_gain": 24.0});
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": set})).unwrap();
    h.run_steps(3);
    assert!((node(&h, "HMF").center().x - button.center().x).abs() < 2.0);
    let on_b = |h: &Harness<'_, SoundApp>| {
        let toggled = h.get_by_label("B, Compare settings").accesskit_node().toggled();
        toggled == Some(egui::accesskit::Toggled::True)
    };
    assert!(!on_b(&h));
    let edge = egui::pos2(button.center().x, button.bottom() - 0.5);
    move_to(&mut h, edge);
    pointer(&mut h, edge, true);
    pointer(&mut h, edge, false);
    h.run_steps(2);
    assert!(on_b(&h), "the click reaches the button");
}
