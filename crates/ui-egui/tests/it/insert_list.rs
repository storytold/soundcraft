//! #2858: UI Customization › Insert slots › In one scrolling list, in the Mix and Edit windows.

use egui::{Key, Pos2, Vec2, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

type Harness = egui_kittest::Harness<'static, SoundApp>;

/// Two tracks, "Vox" with a Gain in its first eight insert slots and "Bass" with eight too, shown as lists.
fn harness(window: &str) -> Harness {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for name in ["Vox", "Bass"] {
        app.run("track.new", json!({"name": name})).unwrap();
        for slot in 0..8 {
            app.run("mix.insert", json!({"track": name, "slot": slot, "plugin": "gain"})).unwrap();
        }
    }
    // Only Inserts A-E: the smallest list. Putting plugins in F-J opened that section.
    app.run("view.mix_section", json!({"section": "inserts_fj"})).unwrap();
    app.run("view.edit_inserts_ae", json!({"value": true})).unwrap();
    app.run("ui.insert_slots", json!({"layout": "list"})).unwrap();
    app.run(window, json!({})).unwrap();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1200.0, 620.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(6);
    h
}

fn slot(letter: char, track: &str) -> String {
    format!("Insert {letter} for {track}")
}

fn place(h: &Harness, letter: char, track: &str) -> Pos2 {
    h.get_by_label(&slot(letter, track)).rect().center()
}

/// One notch of a mouse wheel at a time, `notches` down.
fn wheel_down(h: &mut Harness, at: Pos2, notches: usize) {
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(2);
    for _ in 0..notches {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(20);
    }
}

#[test]
fn the_wheel_scrolls_one_strips_inserts_a_slot_at_a_time() {
    let mut h = harness("window.mix");
    let (a, b, bass) = (place(&h, 'A', "Vox"), place(&h, 'B', "Vox"), place(&h, 'A', "Bass"));
    wheel_down(&mut h, b, 1);
    assert_eq!(place(&h, 'B', "Vox"), a, "one notch moves the list one slot");
    assert_eq!(place(&h, 'A', "Bass"), bass, "the other strip stays put");
    // The end leaves the last plugin (H) and one empty slot (I) in view, however far the wheel goes on.
    wheel_down(&mut h, b, 12);
    let end = place(&h, 'I', "Vox");
    assert!(end.y > a.y && h.query_by_label(&slot('J', "Vox")).is_none());
    assert_eq!(place(&h, 'E', "Vox"), a, "five slots in view: E to I");
    assert_eq!(place(&h, 'A', "Bass"), bass, "nothing else scrolled at the end of the list either");
}

/// Tab reaches the slots out of view, and the list follows the focus.
#[test]
fn keyboard_focus_scrolls_the_list_to_its_slot() {
    for window in ["window.mix", "window.edit"] {
        let mut h = harness(window);
        let top = place(&h, 'A', "Vox");
        h.get_by_label(&slot('A', "Vox")).focus();
        h.run_steps(2);
        for _ in 0..40 {
            if h.get_by_label(&slot('H', "Vox")).accesskit_node().is_focused() {
                break;
            }
            h.key_press(Key::Tab);
            h.run_steps(3);
        }
        assert!(h.get_by_label(&slot('H', "Vox")).accesskit_node().is_focused(), "{window}: Tab reaches slot H");
        assert!(place(&h, 'A', "Vox").y < top.y, "{window}: the list scrolled down to it");
        assert!(place(&h, 'H', "Vox").y > top.y, "{window}: H is in view");
    }
}

#[test]
fn a_plugin_put_out_of_view_scrolls_the_list_to_it() {
    let mut h = harness("window.mix");
    let top = place(&h, 'A', "Vox");
    let reply = h.state_mut().run("mix.insert", json!({"track": "Vox", "plugin": "gain"})).unwrap();
    assert_eq!(reply["slot"], 8);
    h.run_steps(4);
    let five_rows = (place(&h, 'B', "Vox").y - place(&h, 'A', "Vox").y) * 5.0;
    let i = place(&h, 'I', "Vox").y;
    assert!((top.y..top.y + five_rows).contains(&i), "slot I at {i} is in view");
    assert!(!h.state().ui.mix_views.iter().any(|v| v == "inserts_fj"), "no section opens for a list");
}

/// In the Edit window the wheel scrolls a track's inserts over its list, and the tracks elsewhere.
#[test]
fn the_wheel_over_an_edit_window_list_leaves_the_tracks_alone() {
    let mut h = harness("window.edit");
    for _ in 0..12 {
        h.state_mut().run("track.new", json!({"name": "More"})).unwrap();
    }
    h.run_steps(4);
    let (a, b) = (place(&h, 'A', "Vox"), place(&h, 'B', "Vox"));
    wheel_down(&mut h, a, 1);
    assert_eq!(place(&h, 'B', "Vox"), a, "one slot");
    assert_eq!(h.state().edit_layout.scroll_y, 0.0, "the tracks stay");
    let lanes = b + vec2(400.0, 0.0);
    wheel_down(&mut h, lanes, 1);
    assert!(h.state().edit_layout.scroll_y > 0.0, "over the lanes the wheel scrolls the tracks");
}

/// With two insert columns a notch moves a whole column.
#[test]
fn two_edit_window_columns_scroll_a_column_at_a_time() {
    let mut h = harness("window.edit");
    h.state_mut().run("view.edit_inserts_fj", json!({"value": true})).unwrap();
    // Three rows: two columns show A to F of the nine slots.
    let vox = h.state().engine.session().tracks[0].id.0;
    h.state_mut().run("track.height", json!({"tracks": [vox], "height": 60})).unwrap();
    h.run_steps(4);
    let (a, d) = (place(&h, 'A', "Vox"), place(&h, 'D', "Vox"));
    assert!(d.x > a.x && d.y == a.y, "D starts the second column");
    wheel_down(&mut h, a, 1);
    assert_eq!(place(&h, 'D', "Vox"), a, "the second column is now the first");
}

/// On a track tall enough for every slot in one column, two columns still share the slots: A to E, then F to J.
#[test]
fn two_columns_on_a_tall_track_share_the_slots() {
    let mut h = harness("window.edit");
    h.state_mut().run("view.edit_inserts_fj", json!({"value": true})).unwrap();
    let vox = h.state().engine.session().tracks[0].id.0;
    h.state_mut().run("track.height", json!({"tracks": [vox], "height": 240})).unwrap();
    h.run_steps(4);
    let (a, f) = (place(&h, 'A', "Vox"), place(&h, 'F', "Vox"));
    assert!(f.x > a.x && f.y == a.y, "F starts the second column: {a:?} {f:?}");
}

/// Small tracks draw squares, and there too two columns share the slots: A to E, then F to J.
#[test]
fn two_columns_of_squares_on_a_small_track_share_the_slots() {
    let mut h = harness("window.edit");
    h.state_mut().run("view.edit_inserts_fj", json!({"value": true})).unwrap();
    let vox = h.state().engine.session().tracks[0].id.0;
    h.state_mut().run("track.height", json!({"tracks": [vox], "height": "small"})).unwrap();
    h.run_steps(4);
    let (a, f) = (place(&h, 'A', "Vox"), place(&h, 'F', "Vox"));
    assert!(f.x > a.x && f.y == a.y, "F starts the second column: {a:?} {f:?}");
}

/// `tracks` tracks with a Gain each, and eight on the one at `long`, in the Edit window. Its list shows
/// the last of them: D to H.
fn edit_with_a_long_chain(tracks: usize, long: usize) -> Harness {
    let mut h = harness("window.edit");
    h.state_mut().run("session.new", json!({"replace": true})).unwrap();
    for n in 0..tracks {
        let name = format!("T{n}");
        h.state_mut().run("track.new", json!({"name": name})).unwrap();
        for slot in 0..if n == long { 8 } else { 1 } {
            h.state_mut().run("mix.insert", json!({"track": name, "slot": slot, "plugin": "gain"})).unwrap();
        }
    }
    h.state_mut().run("view.edit_inserts_ae", json!({"value": true})).unwrap();
    h.run_steps(6);
    h
}

fn swipe(h: &mut Harness, source: egui::MouseWheelSource, phase: egui::TouchPhase, y: f32, modifiers: egui::Modifiers) {
    h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, y), phase, source, modifiers });
    h.run_steps(1);
}

/// `first` and a wheel movement in one pass: the harness gives each event it queues a pass of its own.
fn wheel_in_the_pass_of(h: &mut Harness, first: egui::Event, y: f32, modifiers: egui::Modifiers) {
    let (unit, source, phase) = (egui::MouseWheelUnit::Point, egui::MouseWheelSource::Wheel, egui::TouchPhase::Move);
    h.input_mut().events.extend([first, egui::Event::MouseWheel { unit, delta: vec2(0.0, y), phase, source, modifiers }]);
    h.run_steps(20);
}

/// A swipe down the tracks goes on when a list comes under the pointer, and so does its glide after the fingers lift.
#[test]
fn a_swipe_that_began_on_the_tracks_passes_a_long_list() {
    use egui::{MouseWheelSource as Source, TouchPhase as Phase};
    let mut h = edit_with_a_long_chain(30, 3);
    let from = place(&h, 'A', "T0");
    let rows = &h.state().edit_layout.rows;
    let gap = rows[3].1[1] - rows[0].1[1];
    h.event(egui::Event::PointerMoved(from));
    h.run_steps(3);
    let none = egui::Modifiers::NONE;
    // The fingers stop with the long list right under the pointer.
    swipe(&mut h, Source::Trackpad, Phase::Start, 0.0, none);
    for _ in 0..10 {
        swipe(&mut h, Source::Trackpad, Phase::Move, -gap / 10.0, none);
    }
    swipe(&mut h, Source::Trackpad, Phase::End, 0.0, none);
    h.run_steps(3);
    let lifted = h.state().edit_layout.scroll_y;
    assert!((lifted - gap).abs() < 6.0, "the list is under the pointer: {lifted} of {gap}");
    let d = place(&h, 'D', "T3");
    assert!((d.y - from.y).abs() < 6.0);
    swipe(&mut h, Source::Momentum, Phase::Start, 0.0, none);
    for _ in 0..10 {
        swipe(&mut h, Source::Momentum, Phase::Move, -2.0, none);
    }
    swipe(&mut h, Source::Momentum, Phase::End, 0.0, none);
    h.run_steps(3);
    let glided = h.state().edit_layout.scroll_y - lifted;
    assert!(glided > 14.0, "the glide moves the tracks on: {glided}");
    assert!((d.y - place(&h, 'D', "T3").y - glided).abs() < 0.5, "and not the list");
    // A new swipe over the list is the list's.
    let at = place(&h, 'E', "T3");
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(3);
    let tracks = h.state().edit_layout.scroll_y;
    swipe(&mut h, Source::Trackpad, Phase::Start, 0.0, none);
    for _ in 0..4 {
        swipe(&mut h, Source::Trackpad, Phase::Move, -17.0, none);
    }
    swipe(&mut h, Source::Trackpad, Phase::End, 0.0, none);
    h.run_steps(3);
    assert_eq!(h.state().edit_layout.scroll_y, tracks, "the tracks stay");
    assert!(place(&h, 'E', "T3").y < at.y, "the list scrolls");
}

/// The wheel with Alt held over a list zooms the timeline, as it does everywhere in the Edit window: the tracks and the
/// list stay where they are. (The test keeps its old name.)
#[test]
fn the_wheel_with_alt_held_over_a_list_scrolls_the_tracks() {
    // Alt goes down well before the wheel turns, or in the same pass.
    for held_before in [true, false] {
        let mut h = edit_with_a_long_chain(30, 2);
        let d = place(&h, 'D', "T2");
        h.event(egui::Event::PointerMoved(d));
        h.run_steps(3);
        let alt = egui::Event::ModifiersChanged(egui::Modifiers::ALT);
        if held_before {
            h.event(alt.clone());
            h.run_steps(3);
        }
        let spp = h.state().engine.session().edit.zoom.samples_per_px;
        wheel_in_the_pass_of(&mut h, alt, -40.0, egui::Modifiers::ALT);
        let tracks = h.state().edit_layout.scroll_y;
        assert_eq!(tracks, 0.0, "held before: {held_before}, the tracks stay");
        assert!((d.y - place(&h, 'D', "T2").y).abs() < 0.5, "held before: {held_before}, the list didn't move");
        let after = h.state().engine.session().edit.zoom.samples_per_px;
        assert!(after > spp, "held before: {held_before}, a turn down zooms out: {spp} -> {after}");
    }
}

/// A swipe that zooms with Option goes on zooming when Option is let go, and its glide too: the list under the pointer
/// stays where it is, and so do the tracks.
#[test]
fn an_option_swipe_over_a_list_leaves_it_alone_after_option_is_let_go() {
    use egui::{MouseWheelSource as Source, TouchPhase as Phase};
    let mut h = edit_with_a_long_chain(30, 2);
    let d = place(&h, 'D', "T2");
    h.event(egui::Event::PointerMoved(d));
    h.run_steps(3);
    let (none, alt) = (egui::Modifiers::NONE, egui::Modifiers::ALT);
    let spp = h.state().engine.session().edit.zoom.samples_per_px;
    swipe(&mut h, Source::Trackpad, Phase::Start, 0.0, alt);
    swipe(&mut h, Source::Trackpad, Phase::Move, -40.0, alt);
    let zoomed = h.state().engine.session().edit.zoom.samples_per_px;
    assert!(zoomed > spp, "Option zooms the timeline out: {spp} -> {zoomed}");
    // Option is let go before the fingers lift, and the glide after them has no key either.
    for _ in 0..3 {
        swipe(&mut h, Source::Trackpad, Phase::Move, -40.0, none);
    }
    swipe(&mut h, Source::Trackpad, Phase::End, 0.0, none);
    swipe(&mut h, Source::Momentum, Phase::Start, 0.0, none);
    for _ in 0..3 {
        swipe(&mut h, Source::Momentum, Phase::Move, -40.0, none);
    }
    swipe(&mut h, Source::Momentum, Phase::End, 0.0, none);
    h.run_steps(3);
    assert!(h.state().engine.session().edit.zoom.samples_per_px > zoomed, "the swipe goes on zooming");
    assert_eq!(h.state().edit_layout.scroll_y, 0.0, "the tracks stay");
    assert!((d.y - place(&h, 'D', "T2").y).abs() < 0.5, "and the list stays");
}

/// The wheel turns in the same pass that the pointer comes onto a list, from another one or from beside them.
#[test]
fn a_new_scroll_is_the_list_s_the_pointer_just_reached() {
    for (window, from_a_list) in [("window.mix", true), ("window.mix", false), ("window.edit", true), ("window.edit", false)] {
        let what = format!("{window}, from a list: {from_a_list}");
        let mut h = harness(window);
        for _ in 0..12 {
            h.state_mut().run("track.new", json!({"name": "More"})).unwrap();
        }
        h.run_steps(4);
        let (vox, a, b) = (place(&h, 'A', "Vox"), place(&h, 'A', "Bass"), place(&h, 'B', "Bass"));
        h.event(egui::Event::PointerMoved(if from_a_list { vox } else { egui::pos2(1000.0, 300.0) }));
        h.run_steps(3);
        wheel_in_the_pass_of(&mut h, egui::Event::PointerMoved(b), -17.0, egui::Modifiers::NONE);
        assert_eq!(place(&h, 'B', "Bass"), a, "{what}: the list under the pointer moved a slot");
        assert_eq!(place(&h, 'A', "Vox"), vox, "{what}: nothing else moved");
        assert_eq!(h.state().edit_layout.scroll_y, 0.0, "{what}: nor did the tracks");
    }
}

/// One notch is one slot, whatever size the system or the browser gives it; a trackpad's movement counts in full.
#[test]
fn a_notch_of_any_size_moves_the_list_one_slot() {
    use egui::{MouseWheelSource as Source, MouseWheelUnit as Unit};
    for (unit, source, y, slot_on_top) in [
        (Unit::Line, Source::Wheel, 0.1, 'B'),
        (Unit::Line, Source::Wheel, 14.0, 'B'),
        (Unit::Line, Source::Unknown, 3.0, 'B'),
        (Unit::Point, Source::Unknown, 100.0, 'B'),
        (Unit::Point, Source::Trackpad, 51.0, 'D'),
    ] {
        let mut h = harness("window.mix");
        let a = place(&h, 'A', "Vox");
        h.event(egui::Event::PointerMoved(a));
        h.run_steps(3);
        h.event(egui::Event::MouseWheel { unit, delta: vec2(0.0, -y), phase: egui::TouchPhase::Move, source, modifiers: egui::Modifiers::NONE });
        h.run_steps(20);
        assert_eq!(place(&h, slot_on_top, "Vox"), a, "{y} {unit:?} from {source:?}");
    }
}

/// A swipe down the tracks ends over a long list, its last movement and its end in one pass.
#[test]
fn the_end_of_a_swipe_over_the_tracks_leaves_the_list_alone() {
    use egui::{MouseWheelSource as Source, TouchPhase as Phase};
    let mut h = edit_with_a_long_chain(30, 3);
    let from = place(&h, 'A', "T0");
    let rows = &h.state().edit_layout.rows;
    let gap = rows[3].1[1] - rows[0].1[1];
    h.event(egui::Event::PointerMoved(from));
    h.run_steps(3);
    let none = egui::Modifiers::NONE;
    swipe(&mut h, Source::Trackpad, Phase::Start, 0.0, none);
    for _ in 0..10 {
        swipe(&mut h, Source::Trackpad, Phase::Move, -gap / 10.0, none);
    }
    let on_top = place(&h, 'D', "T3").y - h.state().edit_layout.rows[3].1[1];
    let event = |phase, y| egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, y),
        phase,
        source: Source::Trackpad,
        modifiers: none,
    };
    h.input_mut().events.extend([event(Phase::Move, -34.0), event(Phase::End, 0.0)]);
    h.run_steps(5);
    assert_eq!(place(&h, 'D', "T3").y - h.state().edit_layout.rows[3].1[1], on_top, "the list didn't scroll");
}

/// An Edit window too low for its rulers scrolls as a whole, but not with the wheel over a list.
#[test]
fn a_low_edit_window_stays_put_as_its_list_scrolls() {
    let mut h = harness("window.edit");
    let height = 620.0 - h.state().edit_layout.timeline[3] + h.state().edit_layout.timeline[1] + 60.0;
    h.set_size(vec2(1200.0, height));
    h.run_steps(4);
    let (a, body) = (place(&h, 'A', "Vox"), h.state().edit_layout.body);
    assert!(body[3] - body[1] > 0.0 && a.y < height, "the list is in view: {a:?} of {height}, {body:?}");
    wheel_down(&mut h, a, 1);
    assert_eq!(h.state().edit_layout.body, body, "the window's body stays");
    assert_eq!(place(&h, 'B', "Vox"), a, "the list scrolls");
    // Beside the list the wheel does scroll it: the window is low enough for this test.
    wheel_down(&mut h, a + vec2(400.0, 0.0), 1);
    assert_ne!(h.state().edit_layout.body, body);
}

/// The menu of a slot that has the focus opens where it can be seen, also with the slot scrolled out of view.
#[test]
fn the_menu_of_a_slot_out_of_view_opens_on_screen() {
    let mut h = harness("window.mix");
    let (a, b) = (place(&h, 'A', "Vox"), place(&h, 'B', "Vox"));
    h.get_by_label(&slot('A', "Vox")).focus();
    h.run_steps(3);
    wheel_down(&mut h, b, 3);
    assert!(place(&h, 'A', "Vox").y < a.y - 40.0, "slot A is out of view");
    let before: Vec<_> = h.ctx.memory(|m| m.areas().visible_layer_ids().into_iter().collect());
    h.key_press_modifiers(egui::Modifiers::SHIFT, Key::F10);
    h.run_steps(4);
    let menu = h.ctx.memory(|m| m.areas().visible_layer_ids().into_iter().find(|l| !before.contains(l))).expect("the menu opened");
    let rect = h.ctx.memory(|m| m.area_rect(menu.id)).expect("it has a place");
    assert!(h.ctx.content_rect().contains_rect(rect), "{rect:?} is on screen");
}

/// A layout that isn't a string is refused, instead of read as a question for the current one.
#[test]
fn the_layout_command_refuses_what_is_not_a_layout() {
    let mut h = harness("window.mix");
    let app = h.state_mut();
    for layout in [json!(1), json!(null), json!("rows")] {
        assert!(app.run("ui.insert_slots", json!({"layout": layout})).is_err(), "{layout}");
    }
    assert_eq!(app.run("ui.insert_slots", json!({})).unwrap()["layout"], "list", "nothing changed");
}

/// In a Mix window too short for its strips, Shift+Tab onto a slot out of the list's view brings it into the Mix's too.
#[test]
fn a_short_mix_follows_the_focus_into_the_list() {
    let mut h = harness("window.mix");
    h.set_size(vec2(1200.0, 320.0));
    h.run_steps(4);
    let send = h.get_by_label("a, Send A for Vox").rect();
    h.get_by_label("a, Send A for Vox").focus();
    h.run_steps(3);
    let bar = h.get_by_role_and_label(egui::accesskit::Role::ScrollBar, "Mix").rect();
    let at = h.get_by_label("a, Send A for Vox").rect().center();
    // Scroll down until Send A is at the top, with the pointer off the lists.
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(2);
    let down = h.get_by_label("a, Send A for Vox").rect().top() - bar.top();
    swipe(&mut h, egui::MouseWheelSource::Wheel, egui::TouchPhase::Move, -down, egui::Modifiers::NONE);
    h.run_steps(25);
    assert!(h.get_by_label("a, Send A for Vox").rect().top() < send.top().max(bar.top() + 20.0), "Send A is at the top");
    h.key_press_modifiers(egui::Modifiers::SHIFT, Key::Tab);
    h.run_steps(30);
    let id = h.ctx.memory(|m| m.focused()).expect("something has the focus");
    let focus = h.ctx.read_response(id).expect("it was drawn").rect;
    let i = place(&h, 'I', "Vox");
    assert!((focus.center().y - i.y).abs() < 2.0, "the focus is on slot I, the last of the list: {focus:?}, {i:?}");
    assert!(focus.top() >= bar.top() - 0.5 && focus.bottom() <= bar.bottom() + 0.5, "{focus:?} is in view, {bar:?}");
}

/// The bottom edge of the last row in view is that row's own, not that of the slot scrolled out below it.
#[test]
fn a_click_on_the_lists_bottom_edge_stays_on_the_last_row() {
    let mut h = harness("window.mix");
    let e = h.get_by_label("Replace Insert E for Vox").rect();
    assert_eq!(e.bottom(), h.get_by_label("Replace Insert F for Vox").rect().top(), "the dots touch at the list's edge");
    let edge = egui::pos2(e.center().x, e.bottom());
    h.hover_at(edge);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: edge, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.run_steps(2);
    }
    let vox = h.state().engine.session().tracks[0].id;
    let menu = h.state().ui.plugin_window_focus.menu_slot.map(|(slot, _)| slot);
    assert_eq!(menu, Some((vox, 4)), "slot E gets the click, not the hidden F");
}

/// Another session's tracks can have the same ids: its lists open at the top.
#[test]
fn a_session_opens_with_its_lists_at_the_top() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lists.scraft");
    let mut h = harness("window.mix");
    h.state_mut().run("session.save_as", json!({"path": path})).unwrap();
    let (a, b) = (place(&h, 'A', "Vox"), place(&h, 'B', "Vox"));
    wheel_down(&mut h, b, 3);
    assert!(place(&h, 'A', "Vox").y < a.y, "scrolled");
    // This one's list hasn't shown the new plugin's slot yet when the session goes.
    h.state_mut().run("mix.insert", json!({"track": "Bass", "plugin": "gain"})).unwrap();
    let bass = place(&h, 'A', "Bass");
    h.state_mut().run("session.open", json!({"path": path, "replace": true})).unwrap();
    h.run_steps(30);
    assert_eq!(place(&h, 'A', "Vox"), a);
    assert_eq!(place(&h, 'A', "Bass"), bass);
}
