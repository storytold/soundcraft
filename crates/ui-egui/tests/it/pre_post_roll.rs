//! Pre- and post-roll lengths are set in the Transport window's fields and by dragging their flags
//! in the Main Timebase ruler.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

const SEC: i64 = 48_000;

/// The app with one track, a selection from 4 s to 6 s, the expanded Transport window and the
/// main counter in `format`.
fn harness(format: &str) -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({})).unwrap();
    engine.execute("view.main_counter", &json!({"format": format})).unwrap();
    engine.execute("view.transport_expanded", &json!({"value": true})).unwrap();
    engine.execute("view.zoom_set", &json!({"samples_per_px": 400.0})).unwrap();
    engine.execute("edit.select", &json!({"start": 4 * SEC, "end": 6 * SEC})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.show_transport = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn roll(h: &Harness<'_, SoundApp>) -> (i64, i64) {
    let e = &h.state().engine.session().edit;
    (e.pre_roll, e.post_roll)
}

fn field_text(h: &Harness<'_, SoundApp>, label: &str) -> String {
    h.get_by_role_and_label(Role::TextInput, label).value().unwrap_or_default()
}

/// Clicks a field (which selects its whole value), types `text` and runs a few frames.
fn type_into(h: &mut Harness<'_, SoundApp>, label: &str, text: &str) {
    h.get_by_role_and_label(Role::TextInput, label).click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, label).type_text(text);
    h.run_steps(2);
}

#[test]
fn the_transport_fields_show_the_lengths_in_the_main_counter_format() {
    let mut h = harness("min_secs");
    assert_eq!(roll(&h), (2 * SEC, 2 * SEC), "new sessions start with 2 s of each");
    assert_eq!(field_text(&h, "Pre-roll"), "0:02.000");
    assert_eq!(field_text(&h, "Post-roll"), "0:02.000");
    h.state_mut().run("view.main_counter", json!({"format": "samples"})).unwrap();
    h.run_steps(2);
    assert_eq!(field_text(&h, "Pre-roll"), "96000");
    // 120 bpm in 4/4: two seconds are one bar.
    h.state_mut().run("view.main_counter", json!({"format": "bars_beats"})).unwrap();
    h.run_steps(2);
    assert_eq!(field_text(&h, "Pre-roll"), "1| 0| 000");
}

#[test]
fn typing_a_pre_roll_and_pressing_enter_sets_it() {
    let mut h = harness("min_secs");
    type_into(&mut h, "Pre-roll", "0:01.5");
    assert_eq!(roll(&h).0, 2 * SEC, "nothing changes before the value is entered");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(roll(&h), (SEC + SEC / 2, 2 * SEC));
    assert_eq!(field_text(&h, "Pre-roll"), "0:01.500");
    assert!(h.state().engine.is_dirty(), "the length is saved with the session");
}

#[test]
fn a_slash_enters_the_pre_roll_and_moves_on_to_the_post_roll() {
    let mut h = harness("min_secs");
    type_into(&mut h, "Pre-roll", "1/");
    assert_eq!(roll(&h), (SEC, 2 * SEC), "the slash enters the pre-roll alone");
    assert!(h.get_by_role_and_label(Role::TextInput, "Post-roll").is_focused());
    assert_eq!(field_text(&h, "Post-roll"), "0:02.000");
    h.get_by_role_and_label(Role::TextInput, "Post-roll").type_text("0.25");
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(roll(&h), (SEC, SEC / 4));
}

/// Pressing `/` with nothing typed only moves on, as `/` moves between the counter fields:
/// clicking selects the whole value, so the `/` replaces it.
#[test]
fn a_slash_alone_keeps_the_pre_roll_and_moves_on_to_the_post_roll() {
    let mut h = harness("min_secs");
    type_into(&mut h, "Pre-roll", "/");
    assert_eq!(roll(&h), (2 * SEC, 2 * SEC));
    let status = h.state().ui.status.clone();
    assert!(!status.contains("not a length"), "{status}");
    assert_eq!(field_text(&h, "Pre-roll"), "0:02.000");
    assert!(h.get_by_role_and_label(Role::TextInput, "Post-roll").is_focused());
}

#[test]
fn switching_to_another_app_mid_entry_keeps_the_typed_text() {
    let mut h = harness("min_secs");
    type_into(&mut h, "Pre-roll", "0:03");
    h.input_mut().focused = false;
    h.run_steps(3);
    h.input_mut().focused = true;
    h.run_steps(2);
    assert_eq!(field_text(&h, "Pre-roll"), "0:03");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(roll(&h).0, 3 * SEC);
}

#[test]
fn bars_and_beats_lengths_count_beats_back_from_the_selection_start() {
    let mut h = harness("bars_beats");
    // Two beats at 120 bpm are one second.
    type_into(&mut h, "Pre-roll", "0|2|000");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(roll(&h).0, SEC);
    assert_eq!(field_text(&h, "Pre-roll"), "0| 2| 000");
}

#[test]
fn an_unreadable_length_changes_nothing_and_says_why() {
    let mut h = harness("min_secs");
    type_into(&mut h, "Pre-roll", "soon");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(roll(&h).0, 2 * SEC);
    assert_eq!(field_text(&h, "Pre-roll"), "0:02.000", "the field shows the kept value again");
    let status = h.state().ui.status.clone();
    assert!(status.contains("soon") && status.contains("Min:Secs"), "{status}");
}

#[test]
fn escape_leaves_the_length_as_it_was() {
    let mut h = harness("min_secs");
    type_into(&mut h, "Pre-roll", "0:05");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert_eq!(roll(&h).0, 2 * SEC);
    assert_eq!(field_text(&h, "Pre-roll"), "0:02.000");
}

fn drag(h: &mut Harness<'_, SoundApp>, from: Pos2, to: Pos2, modifiers: Modifiers) {
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
    h.event(Event::ModifiersChanged(modifiers));
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    h.event(button(from, true));
    h.run_steps(1);
    for k in 1..=4 {
        h.event(Event::PointerMoved(from + (to - from) * (k as f32 / 4.0)));
        h.run_steps(1);
    }
    h.event(button(to, false));
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
}

#[test]
fn the_flags_sit_at_the_pre_and_post_roll_points_of_the_main_timebase_ruler() {
    let h = harness("min_secs");
    let s = h.state().engine.session();
    let [x0, ..] = h.state().edit_layout.timeline;
    let x_of = |at: i64| x0 + ((at - s.edit.zoom.scroll) as f64 / s.edit.zoom.samples_per_px) as f32;
    let pre = h.get_by_label("Pre-roll flag").rect();
    let post = h.get_by_label("Post-roll flag").rect();
    assert!((pre.center().x - x_of(2 * SEC)).abs() < 1.0, "{pre:?}");
    assert!((post.center().x - x_of(8 * SEC)).abs() < 1.0, "{post:?}");
}

#[test]
fn dragging_the_pre_roll_flag_sets_the_pre_roll() {
    let mut h = harness("min_secs");
    let at = h.get_by_label("Pre-roll flag").rect().center();
    // 400 samples a point: 60 points to the right is half a second less pre-roll.
    drag(&mut h, at, at + vec2(60.0, 0.0), Modifiers::NONE);
    assert_eq!(roll(&h), (2 * SEC - 24_000, 2 * SEC));
    assert_eq!(field_text(&h, "Pre-roll"), "0:01.500");
    assert_eq!(h.state().engine.session().edit.selection.start, 4 * SEC, "the selection stays");
    // Past the selection start the pre-roll stops at zero.
    let at = h.get_by_label("Pre-roll flag").rect().center();
    drag(&mut h, at, at + vec2(400.0, 0.0), Modifiers::NONE);
    assert_eq!(roll(&h).0, 0);
}

#[test]
fn alt_dragging_a_flag_sets_both_lengths_to_the_same_amount() {
    let mut h = harness("min_secs");
    let at = h.get_by_label("Post-roll flag").rect().center();
    drag(&mut h, at, at + vec2(120.0, 0.0), Modifiers::ALT);
    assert_eq!(roll(&h), (3 * SEC, 3 * SEC));
}

#[test]
fn alt_held_at_the_press_keeps_the_drag_an_alt_drag() {
    let mut h = harness("min_secs");
    let from = h.get_by_label("Pre-roll flag").rect().center();
    let to = from + vec2(-120.0, 0.0);
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    h.event(Event::ModifiersChanged(Modifiers::ALT));
    h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::ALT });
    h.run_steps(1);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    for k in 1..=4 {
        h.event(Event::PointerMoved(from + (to - from) * (k as f32 / 4.0)));
        h.run_steps(1);
    }
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(roll(&h), (3 * SEC, 3 * SEC));
}

#[test]
fn the_flags_say_whether_pre_and_post_roll_are_on() {
    let mut h = harness("min_secs");
    let toggled = |h: &Harness<'_, SoundApp>, label: &str| h.get_by_label(label).accesskit_node().toggled();
    assert_eq!(toggled(&h, "Pre-roll flag"), Some(egui::accesskit::Toggled::False));
    assert_eq!(toggled(&h, "Post-roll flag"), Some(egui::accesskit::Toggled::False));
    h.state_mut().run("options.pre_post_roll", json!({})).unwrap();
    h.run_steps(2);
    assert!(h.state().engine.session().edit.pre_post_roll);
    assert_eq!(toggled(&h, "Pre-roll flag"), Some(egui::accesskit::Toggled::True));
    assert_eq!(toggled(&h, "Post-roll flag"), Some(egui::accesskit::Toggled::True));
}

#[test]
fn only_a_selection_shows_a_post_roll_flag() {
    let mut h = harness("min_secs");
    h.state_mut().run("edit.select", json!({"start": 4 * SEC, "end": 4 * SEC})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("Pre-roll flag").is_some(), "playback from the insertion point starts at the pre-roll");
    assert!(h.query_by_label("Post-roll flag").is_none(), "with no selection end there is nothing to roll past");
}

#[test]
fn an_untouched_field_left_after_the_counter_format_changes_keeps_the_length() {
    let mut h = harness("samples");
    h.get_by_role_and_label(Role::TextInput, "Pre-roll").click();
    h.run_steps(2);
    assert_eq!(field_text(&h, "Pre-roll"), "96000");
    // Automation, a shortcut or a script changes the main counter while the field has focus.
    h.state_mut().run("view.main_counter", json!({"format": "bars_beats"})).unwrap();
    h.run_steps(2);
    h.key_press(Key::Tab);
    h.run_steps(3);
    assert_eq!(roll(&h).0, 2 * SEC, "96000 is not read as 96000 bars");
    assert_eq!(field_text(&h, "Pre-roll"), "1| 0| 000");
}

#[test]
fn a_length_typed_before_the_counter_format_changes_is_read_in_its_own_format() {
    let mut h = harness("samples");
    type_into(&mut h, "Pre-roll", "48000");
    h.state_mut().run("view.main_counter", json!({"format": "bars_beats"})).unwrap();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(roll(&h).0, SEC, "48000 samples, not 48000 bars");
    assert_eq!(field_text(&h, "Pre-roll"), "0| 2| 000");
}

#[test]
fn pressing_a_flag_without_moving_it_keeps_the_length() {
    let mut h = harness("min_secs");
    let at = h.get_by_label("Pre-roll flag").rect().center() + vec2(3.0, 0.0);
    let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(at));
    h.run_steps(1);
    h.event(button(true));
    h.run_steps(2);
    h.event(button(false));
    h.run_steps(2);
    assert_eq!(roll(&h), (2 * SEC, 2 * SEC));
}

#[test]
fn a_pre_roll_flag_dragged_past_zero_stops_at_zero() {
    let mut h = harness("min_secs");
    assert_eq!(h.state().engine.session().edit.zoom.scroll, 0);
    let at = h.get_by_label("Pre-roll flag").rect().center();
    // The flag is at 2 s, 240 points from zero: 400 points to the left is past it.
    drag(&mut h, at, at - vec2(400.0, 0.0), Modifiers::NONE);
    assert_eq!(roll(&h), (4 * SEC, 2 * SEC), "the pre-roll reaches back to zero and no further");
}

#[test]
fn both_flags_stay_draggable_when_they_meet() {
    let mut h = harness("min_secs");
    h.state_mut().run("edit.select", json!({"start": 4 * SEC, "end": 4 * SEC + 1})).unwrap();
    h.state_mut().run("options.pre_roll", json!({"length": 0})).unwrap();
    h.state_mut().run("options.post_roll", json!({"length": 0})).unwrap();
    h.run_steps(2);
    let pre = h.get_by_label("Pre-roll flag").rect();
    let post = h.get_by_label("Post-roll flag").rect();
    // Each flag is grabbed by its pennant, on its own side of the pole; 60 points are 24000 samples.
    let pole = pre.center().x.midpoint(post.center().x);
    drag(&mut h, Pos2::new(pole - 4.0, pre.center().y), Pos2::new(pole - 60.0, pre.center().y), Modifiers::NONE);
    assert_eq!(roll(&h), (24_000, 0));
    drag(&mut h, Pos2::new(pole + 4.0, post.center().y), Pos2::new(pole + 60.0, post.center().y), Modifiers::NONE);
    assert_eq!(roll(&h), (24_000, 24_000 - 1), "the post-roll counts from the selection end, one sample on");
}

#[test]
fn a_move_that_comes_with_the_press_still_sets_the_length() {
    let mut h = harness("min_secs");
    let from = h.get_by_label("Pre-roll flag").rect().center();
    let to = from + vec2(3.0, 0.0);
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    // The press and the first move arrive in the same frame, and the release comes where it ended:
    // the move counts.
    h.input_mut().events.extend([button(from, true), Event::PointerMoved(to)]);
    h.run_steps(1);
    h.event(button(to, false));
    h.run_steps(2);
    // 3 points at 400 samples a point.
    assert_eq!(roll(&h), (2 * SEC - 1_200, 2 * SEC));
}

/// With a meter change inside the pre-roll, two lengths can show the same Bars|Beats text: at
/// 120 bpm, 4/4 changing to 3/4 at 2 s and the selection start at 3.5 s, both 2 s and 1.5 s are
/// one bar, and the text reads back as 1.5 s. A field left as it showed keeps its 2 s, whether it
/// is left by Tab or by Enter.
#[test]
fn an_untouched_bars_and_beats_field_keeps_a_length_that_shares_its_text() {
    for leave in [Key::Tab, Key::Enter] {
        let mut h = harness("bars_beats");
        h.state_mut().run("event.meter", json!({"numerator": 3, "denominator": 4, "at": 2 * SEC})).unwrap();
        h.state_mut().run("edit.select", json!({"start": 3 * SEC + SEC / 2, "end": 6 * SEC})).unwrap();
        h.state_mut().run("options.pre_roll", json!({"length": 2 * SEC})).unwrap();
        h.run_steps(2);
        assert_eq!(field_text(&h, "Pre-roll"), "1| 0| 000");
        h.get_by_role_and_label(Role::TextInput, "Pre-roll").click();
        h.run_steps(2);
        h.key_press(leave);
        h.run_steps(3);
        assert_eq!(roll(&h).0, 2 * SEC, "{leave:?} without an edit keeps 2 s");
        assert_eq!(field_text(&h, "Pre-roll"), "1| 0| 000");
    }
}

/// The x of `at` in the Edit window timeline.
fn x_at(h: &Harness<'_, SoundApp>, at: i64) -> f32 {
    let s = h.state().engine.session();
    let [x0, ..] = h.state().edit_layout.timeline;
    x0 + ((at - s.edit.zoom.scroll) as f64 / s.edit.zoom.samples_per_px) as f32
}

/// In Grid mode a flag dropped on an off-grid selection edge lands on the edge, not on the grid
/// line next to it: dragging a flag to the selection edge sets its length to zero.
#[test]
fn a_flag_dropped_on_an_off_grid_selection_edge_sets_zero_in_grid_mode() {
    let mut h = harness("min_secs");
    let (start, end) = (4 * SEC + 14_400, 6 * SEC + 14_400);
    h.state_mut().run("edit.mode", json!({"mode": "grid"})).unwrap();
    h.state_mut().run("view.grid", json!({"value": {"seconds": 1.0}})).unwrap();
    h.state_mut().run("edit.select", json!({"start": start, "end": end})).unwrap();
    h.run_steps(2);
    let pre = h.get_by_label("Pre-roll flag").rect().center();
    let to = Pos2::new(x_at(&h, start), pre.y);
    drag(&mut h, pre, to, Modifiers::NONE);
    let post = h.get_by_label("Post-roll flag").rect().center();
    let to = Pos2::new(x_at(&h, end), post.y);
    drag(&mut h, post, to, Modifiers::NONE);
    assert_eq!(roll(&h), (0, 0));
    // Away from the edge the flag still snaps to the grid: 3 s, one second before the selection start.
    let pre = h.get_by_label("Pre-roll flag").rect().center();
    let to = Pos2::new(x_at(&h, 3 * SEC + 2_000), pre.y);
    drag(&mut h, pre, to, Modifiers::NONE);
    assert_eq!(roll(&h).0, start - 3 * SEC);
}

/// Tab alone, from the start of the window, reaches both flags, and the arrows then move the one
/// Tab stopped at.
#[test]
fn tab_from_the_window_start_reaches_the_flags_that_the_arrows_then_move() {
    let mut h = harness("min_secs");
    h.state_mut().run("view.nudge", json!({"value": {"seconds": 0.5}})).unwrap();
    h.run_steps(2);
    let tab_to = |h: &mut Harness<'_, SoundApp>, label: &str| {
        let mut tabs = 0;
        while !h.query_by(|n: &egui_kittest::kittest::AccessKitNode<'_>| n.is_focused() && n.label().is_some_and(|l| l == label)).is_some() {
            assert!(tabs < 200, "Tab did not reach the {label} in {tabs} presses");
            h.key_press(Key::Tab);
            h.run_steps(3);
            tabs += 1;
        }
    };
    tab_to(&mut h, "Pre-roll flag");
    let pre = roll(&h).0;
    h.key_press(Key::ArrowLeft);
    h.run_steps(2);
    assert_eq!(roll(&h).0, pre + SEC / 2, "Left moves the pre-roll flag Tab reached away from the selection");
    tab_to(&mut h, "Post-roll flag");
    let post = roll(&h).1;
    h.key_press(Key::ArrowRight);
    h.run_steps(2);
    assert_eq!(roll(&h).1, post + SEC / 2, "Right moves the post-roll flag");
}

/// A focused flag moves by the Nudge value with the Left and Right arrow keys: away from the
/// selection lengthens its roll, towards it shortens it, down to zero.
#[test]
fn arrow_keys_move_a_focused_flag_by_the_nudge_value() {
    let mut h = harness("min_secs");
    h.state_mut().run("view.nudge", json!({"value": {"seconds": 0.5}})).unwrap();
    h.run_steps(2);
    h.get_by_label("Pre-roll flag").focus();
    h.run_steps(2);
    let before = h.state().engine.session().edit.selection;
    h.key_press(Key::ArrowLeft);
    h.run_steps(2);
    assert_eq!(roll(&h), (2 * SEC + SEC / 2, 2 * SEC));
    for _ in 0..6 {
        h.key_press(Key::ArrowRight);
        h.run_steps(2);
    }
    assert_eq!(roll(&h), (0, 2 * SEC), "the pre-roll stops at zero");
    assert_eq!(h.state().engine.session().edit.selection, before, "the arrows move the flag, not the selection");
    h.get_by_label("Post-roll flag").focus();
    h.run_steps(2);
    h.key_press(Key::ArrowRight);
    h.run_steps(2);
    h.key_press(Key::ArrowRight);
    h.run_steps(2);
    // That took the post-roll flag past the right edge of the view; it keeps the focus.
    h.key_press(Key::ArrowLeft);
    h.run_steps(2);
    assert_eq!(roll(&h), (0, 2 * SEC + SEC / 2));
}

/// A pre-roll flag drawn at zero, its length reaching past it, does not move further left: Left
/// keeps the length rather than reading it from where the flag is drawn. Right still moves it.
#[test]
fn left_on_a_pre_roll_flag_at_zero_keeps_the_pre_roll() {
    let mut h = harness("min_secs");
    h.state_mut().run("view.nudge", json!({"value": {"seconds": 0.5}})).unwrap();
    // A 2 s pre-roll before a selection at 1 s reaches past zero; the flag is drawn at zero.
    h.state_mut().run("edit.select", json!({"start": SEC, "end": 3 * SEC})).unwrap();
    h.run_steps(2);
    h.get_by_label("Pre-roll flag").focus();
    h.run_steps(2);
    h.key_press(Key::ArrowLeft);
    h.run_steps(2);
    assert_eq!(roll(&h), (2 * SEC, 2 * SEC), "Left at zero keeps the pre-roll");
    h.key_press(Key::ArrowRight);
    h.run_steps(2);
    assert_eq!(roll(&h), (SEC / 2, 2 * SEC), "Right moves the flag from where it is drawn");
    // The insertion point at zero, as in a new session.
    h.state_mut().run("edit.select", json!({"start": 0, "end": 0})).unwrap();
    h.state_mut().run("options.pre_roll", json!({"length": 2 * SEC})).unwrap();
    h.run_steps(2);
    h.get_by_label("Pre-roll flag").focus();
    h.run_steps(2);
    h.key_press(Key::ArrowLeft);
    h.run_steps(2);
    assert_eq!(roll(&h).0, 2 * SEC);
}

/// Without the grid, a flag goes where it is dropped, also a few points from the selection edge:
/// only snapping to the grid pulls it onto the edge.
#[test]
fn without_the_grid_a_flag_dropped_near_the_edge_keeps_a_short_length() {
    let mut h = harness("min_secs");
    h.state_mut().run("edit.mode", json!({"mode": "slip"})).unwrap();
    h.run_steps(2);
    let post = h.get_by_label("Post-roll flag").rect().center();
    let to = Pos2::new(x_at(&h, 6 * SEC) + 4.0, post.y);
    drag(&mut h, post, to, Modifiers::NONE);
    let length = roll(&h).1;
    // 4 points at 400 samples a point.
    assert!((1_000..=2_200).contains(&length), "post-roll {length}");
}

/// Only the plain arrow keys move a focused flag: with Shift, Alt or Command held they do not.
#[test]
fn arrow_keys_with_a_modifier_leave_a_focused_flag_alone() {
    let mut h = harness("min_secs");
    h.state_mut().run("view.nudge", json!({"value": {"seconds": 0.5}})).unwrap();
    h.run_steps(2);
    h.get_by_label("Post-roll flag").focus();
    h.run_steps(2);
    for m in [Modifiers::SHIFT, Modifiers::ALT, Modifiers::COMMAND] {
        h.key_press_modifiers(m, Key::ArrowRight);
        h.run_steps(2);
        assert_eq!(roll(&h), (2 * SEC, 2 * SEC), "{m:?}");
    }
    h.key_press(Key::ArrowRight);
    h.run_steps(2);
    assert_eq!(roll(&h), (2 * SEC, 2 * SEC + SEC / 2));
}

/// Key repeat can bring two presses in one frame: both move a focused flag.
#[test]
fn two_presses_in_one_frame_move_a_focused_flag_two_steps() {
    let mut h = harness("min_secs");
    h.state_mut().run("view.nudge", json!({"value": {"seconds": 0.5}})).unwrap();
    h.run_steps(2);
    h.get_by_label("Post-roll flag").focus();
    h.run_steps(2);
    let k = |pressed, repeat| Event::Key { key: Key::ArrowRight, physical_key: None, pressed, repeat, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([k(true, false), k(true, true)]);
    h.step();
    h.input_mut().events.push(k(false, false));
    h.run_steps(2);
    assert_eq!(roll(&h), (2 * SEC, 3 * SEC));
}

/// A focused flag just out of view keeps the focus but takes no press over the header column.
#[test]
fn a_focused_flag_out_of_view_takes_no_press_beside_the_timeline() {
    let mut h = harness("min_secs");
    h.get_by_label("Pre-roll flag").focus();
    h.run_steps(2);
    // The pre-roll flag is at 2 s; scrolled so it sits 3 points left of the timeline.
    h.state_mut().run("view.scroll", json!({"to": 2 * SEC + 3 * 400})).unwrap();
    h.run_steps(3);
    let tl0 = h.state().edit_layout.timeline[0];
    let y = h.get_by_label("Pre-roll flag").rect().center().y;
    drag(&mut h, Pos2::new(tl0 - 6.0, y), Pos2::new(tl0 + 100.0, y), Modifiers::NONE);
    assert_eq!(roll(&h).0, 2 * SEC, "a press over the header column does not grab the flag");
}
