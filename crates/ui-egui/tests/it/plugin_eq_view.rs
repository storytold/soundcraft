//! The EQ's response plot in its plugin window: each band's node edits that band's parameters and
//! nothing else, through `mix.insert_params` (the command presets use), as one undo step per gesture.

use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp};
use std::collections::BTreeMap;

const SLOT: usize = 4;

/// The demo session with EQ 7-Band in a free insert slot of its first track and that slot's window open.
fn harness() -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let track = app.engine.session().tracks[0].id;
    app.engine.execute("mix.insert", &json!({"track": track.0, "slot": SLOT, "plugin": "eq_7band"})).unwrap();
    app.ui.plugin_windows = vec![(track, SLOT)];
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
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

/// The hit square of the node named `label` (the parameter list beside it has a switch of the same name).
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
    drag(&mut h, "3 LMF", vec2(60.0, -50.0));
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
    drag(&mut h, "3 LMF", vec2(60.0, -50.0));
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
        let from = node(&h, "3 LMF").center();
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
    let from = node(&h, "3 LMF").center();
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
    drag(&mut h, "1 HPF, Off", vec2(80.0, -80.0));
    assert_eq!(changed(&before, &params(&h, track)), vec!["hpf_freq"]);
}

#[test]
fn the_arrow_keys_move_a_focused_node() {
    let (mut h, track) = harness();
    let before = params(&h, track);
    h.get_by_role_and_label(Role::Group, "4 MF").focus();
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
    let at = node(&h, "5 HMF").center();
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
    let at = hold_drag(&mut h, "3 LMF", &[away[0], away[1], away[0], vec2(0.0, 0.0)]);
    pointer(&mut h, at, false);
    h.run_steps(2);
    assert!(changed(&before, &params(&h, track)).is_empty(), "{:?}", params(&h, track));
    assert_eq!(h.state().engine.undo_history(), history);
    assert!(h.state().engine.can_redo(), "Redo is kept");

    let at = hold_drag(&mut h, "3 LMF", &away);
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
        let at = hold_drag(&mut h, "3 LMF", &[vec2(30.0, -25.0), vec2(0.0, 0.0)]);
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
    let at = hold_drag(&mut h, "3 LMF", &[vec2(30.0, -25.0)]);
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
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"hpf_freq": 2000.0}})).unwrap();
    h.run_steps(2);
    let before = params(&h, track);
    let steps = h.state().engine.undo_history().len();
    drag(&mut h, "1 HPF, Off", vec2(80.0, 0.0));
    assert!(changed(&before, &params(&h, track)).is_empty());
    assert_eq!(h.state().engine.undo_history().len(), steps, "{:?}", h.state().engine.undo_history());
}

/// Turns of the wheel over one node are one undo step until the pointer leaves it.
#[test]
fn leaving_a_node_ends_its_wheel_undo_step() {
    let (mut h, track) = harness();
    let steps = h.state().engine.undo_history().len();
    click(&mut h, "5 HMF");
    wheel(&mut h);
    wheel(&mut h);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1, "two notches in a row are one step");
    let away = node(&h, "5 HMF").center() + vec2(0.0, 200.0);
    move_to(&mut h, away);
    h.run_steps(2);
    click(&mut h, "5 HMF");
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
    assert!(h.query_by_role_and_label(Role::Group, "1 HPF, Off").is_some());
    h.state_mut().engine.execute("mix.insert_params", &json!({"track": track.0, "slot": SLOT, "params": {"hpf_on": 1.0}})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_role_and_label(Role::Group, "1 HPF").is_some(), "the switched-on band drops the word");
    assert!(h.query_by_role_and_label(Role::Group, "1 HPF, Off").is_none());
}
