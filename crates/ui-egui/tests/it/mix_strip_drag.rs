//! A Mix strip dragged by its name or its colour band moves its track, as a name dragged in the Edit window does.

use super::mix_scrolling::mix;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, Shape, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::SoundApp;

fn order(h: &Harness<SoundApp>) -> Vec<String> {
    h.state().engine.session().tracks.iter().map(|t| t.name.clone()).collect()
}

fn name(h: &Harness<SoundApp>, track: &str) -> Rect {
    h.get_by_label(&format!("{track} track name")).rect()
}

fn button(h: &mut Harness<SoundApp>, pos: Pos2, pressed: bool) {
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

/// Presses at `from` and moves to `to`, without letting go.
fn hold(h: &mut Harness<SoundApp>, from: Pos2, to: Pos2) {
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    button(h, from, true);
    for k in 1..=4 {
        h.event(Event::PointerMoved(from.lerp(to, k as f32 / 4.0)));
        h.run_steps(1);
    }
}

/// The places of the drop marks: lines down the height of the Mix.
fn marks(h: &Harness<SoundApp>) -> Vec<f32> {
    let tall = |s: &Shape| match s {
        Shape::LineSegment { points: [a, b], stroke } if stroke.width == soundcraft_ui_egui::DROP_MARKER_WIDTH && b.y - a.y > 300.0 => Some(a.x),
        _ => None,
    };
    h.output().shapes.iter().filter_map(|c| tall(&c.shape)).collect()
}

fn five() -> Harness<'static, SoundApp> {
    let mut h = mix(vec2(1400.0, 1500.0), 5);
    // `track.new` selects what it makes, and a selected track brings the whole selection.
    h.state_mut().engine.session_mut().edit.selected_tracks.clear();
    h.run_steps(2);
    h
}

#[test]
fn a_strip_dragged_by_its_name_or_colour_band_moves_its_track() {
    for by_band in [false, true] {
        let mut h = five();
        let (from, to) = (name(&h, "Channel 1"), name(&h, "Channel 4"));
        let bottom = h.get_by_label("Comments for Channel 1").rect().max.y;
        let grab = if by_band { egui::pos2(from.center().x, bottom + 9.0) } else { from.center() };
        // Past the middle of the fourth strip: the gap after it.
        let drop = egui::pos2(to.center().x + 12.0, grab.y);
        let undo = h.state().engine.undo_history().len();
        hold(&mut h, grab, drop);
        let marks = marks(&h);
        assert!(marks.iter().any(|x| *x > to.max.x && *x < to.max.x + 12.0), "band {by_band}: marks at {marks:?}, strip {to:?}");
        assert_eq!(order(&h)[0], "Channel 1", "nothing moves before the release");
        button(&mut h, drop, false);
        assert_eq!(order(&h), ["Channel 2", "Channel 3", "Channel 4", "Channel 1", "Channel 5"], "band {by_band}");
        assert_eq!(h.state().engine.undo_history().len(), undo + 1);
    }
}

#[test]
fn a_strip_dropped_on_a_folders_strip_goes_into_the_folder() {
    let mut h = five();
    h.state_mut().run("track.new", json!({"kind": "folder", "name": "Bus"})).unwrap();
    h.state_mut().engine.session_mut().edit.selected_tracks.clear();
    h.run_steps(4);
    let (from, to) = (name(&h, "Channel 2").center(), name(&h, "Bus").center());
    hold(&mut h, from, to);
    button(&mut h, to, false);
    let s = h.state().engine.session();
    assert_eq!(s.track_by_name("Channel 2").unwrap().folder, Some(s.track_by_name("Bus").unwrap().id));
}

/// Strips the field leaves out may stand between two that show, so a drop there would have no one place.
#[test]
fn strips_stay_where_they_are_while_some_are_left_out() {
    let mut h = five();
    h.state_mut().run("view.mix_find", json!({"text": "1, 4"})).unwrap();
    h.run_steps(4);
    let before = order(&h);
    let (from, to) = (name(&h, "Channel 1").center(), name(&h, "Channel 4").center() + vec2(12.0, 0.0));
    hold(&mut h, from, to);
    button(&mut h, to, false);
    assert_eq!(order(&h), before);
}

/// A control client can start Find while the button is held.
#[test]
fn a_held_strip_is_let_go_of_when_strips_are_left_out() {
    let mut h = five();
    let before = order(&h);
    let (from, to) = (name(&h, "Channel 1").center(), name(&h, "Channel 4").center() + vec2(12.0, 0.0));
    hold(&mut h, from, to);
    h.state_mut().run("view.mix_find", json!({"text": "1, 2"})).unwrap();
    h.run_steps(2);
    button(&mut h, to, false);
    assert_eq!(order(&h), before);
}

#[test]
fn a_strip_held_at_the_edge_scrolls_the_mix() {
    let mut h = mix(vec2(900.0, 1500.0), 24);
    h.state_mut().engine.session_mut().edit.selected_tracks.clear();
    h.run_steps(2);
    let from = name(&h, "Channel 1");
    let edge = egui::pos2(895.0, from.center().y);
    hold(&mut h, from.center(), edge);
    h.run_steps(240);
    assert!(name(&h, "Channel 24").max.x < 900.0, "the last strip came into view");
    button(&mut h, edge, false);
    assert_eq!(order(&h).last().unwrap(), "Channel 1");
}
