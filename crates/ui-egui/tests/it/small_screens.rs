//! Windows on a small laptop screen: 1366x768 at 150% interface scale leaves about 911x480 points. What a window needs
//! to be used stays on the screen, or scrolls into view.

use egui::accesskit::Role;
use egui::{Rect, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::docking::Panel;
use soundcraft_ui_egui::{Services, SoundApp};

const SMALL: egui::Vec2 = vec2(911.0, 480.0);

fn harness(size: egui::Vec2, set_up: impl FnOnce(&mut SoundApp)) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    set_up(&mut app);
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(size)
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    h
}

fn screen(size: egui::Vec2) -> Rect {
    Rect::from_min_size(pos2(0.0, 0.0), size)
}

fn open_new_tracks(h: &mut Harness<'_, SoundApp>) {
    let app = h.state_mut();
    assert!(app.dialogs.open_for_command(&app.engine, "track.new"));
}

/// Every button and the name field of the New Tracks row can be reached.
#[test]
fn new_tracks_fits_a_narrow_screen() {
    let mut h = harness(SMALL, |_| {});
    open_new_tracks(&mut h);
    h.run_steps(6);
    let name = h.get_by_role_and_label(Role::TextInput, "Name:").rect();
    let row = [h.get_by_role_and_label(Role::Button, "Cancel").rect(), name, h.get_by_role_and_label(Role::Button, "+").rect()];
    for rect in row {
        assert!(screen(SMALL).contains_rect(rect), "{rect:?} is on the screen");
    }
    let mut wide = harness(vec2(1600.0, 1000.0), |_| {});
    open_new_tracks(&mut wide);
    wide.run_steps(6);
    assert!(wide.get_by_role_and_label(Role::TextInput, "Name:").rect().width() > name.width(), "a wide screen keeps the wide field");
}

/// CleanQ's graph is taller than the screen: its lower end scrolls into view.
#[test]
fn cleanq_scrolls_to_its_lower_end() {
    let mut h = harness(SMALL, |app| {
        let track = app.engine.session().tracks[0].id;
        app.engine.execute("mix.insert", &json!({"track": track.0, "slot": 4, "plugin": "cleanq"})).unwrap();
        app.ui.plugin_windows = vec![(track, 4)];
    });
    let graph = |h: &Harness<'_, SoundApp>| h.get_by_label("Frequency response").rect();
    assert!(graph(&h).bottom() > SMALL.y, "the graph doesn't fit");
    h.hover_at(pos2(SMALL.x / 2.0, SMALL.y / 2.0));
    for _ in 0..20 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -100.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(2);
    }
    assert!(graph(&h).bottom() <= SMALL.y, "the lower end is in view: {:?}", graph(&h));
}

fn cleanq_with_a_band(gain: f64) -> Harness<'static, SoundApp> {
    harness(SMALL, |app| {
        let track = app.engine.session().tracks[0].id;
        let params = json!({"b01_on": 2.0, "b01_gain": gain, "b01_q": 1.0});
        app.engine.execute("mix.insert", &json!({"track": track.0, "slot": 4, "plugin": "cleanq", "params": params})).unwrap();
        app.ui.plugin_windows = vec![(track, 4)];
    })
}

fn node(h: &Harness<'_, SoundApp>) -> egui::Pos2 {
    h.get_by_role_and_label(Role::Slider, "Band 1").rect().center()
}

fn q(h: &Harness<'_, SoundApp>) -> f32 {
    h.state().engine.session().tracks[0].mixer.inserts[4].as_ref().unwrap().params["b01_q"]
}

fn q_of(h: &Harness<'_, SoundApp>, band: &str) -> f32 {
    h.state().engine.session().tracks[0].mixer.inserts[4].as_ref().unwrap().params[band]
}

fn wheel(h: &Harness<'_, SoundApp>, unit: egui::MouseWheelUnit, delta: egui::Vec2) {
    h.event(egui::Event::MouseWheel {
        unit,
        delta,
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    });
}

/// The wheel over a band's node turns its Q and leaves the scrolled graph where it is, also in the passes after a notch.
#[test]
fn the_wheel_over_a_node_does_not_scroll_cleanq() {
    let mut h = cleanq_with_a_band(0.0);
    let (at, before) = (node(&h), q(&h));
    assert!(screen(SMALL).contains(at));
    h.hover_at(at);
    h.run_steps(1);
    wheel(&h, egui::MouseWheelUnit::Line, vec2(0.0, -1.0));
    h.run_steps(20);
    assert_ne!(q(&h), before, "the notch turned the Q");
    assert_eq!(node(&h), at, "the graph stays");
}

/// Off the node, the wheel scrolls all the way at once, also right after it turned the band's Q.
#[test]
fn the_wheel_scrolls_cleanq_right_after_it_turned_a_q() {
    let scrolled = |turn_first: bool| {
        let mut h = cleanq_with_a_band(-2.0);
        let at = node(&h);
        h.hover_at(at);
        h.run_steps(1);
        if turn_first {
            wheel(&h, egui::MouseWheelUnit::Line, vec2(0.0, -1.0));
            h.run_steps(20);
        }
        h.hover_at(pos2(at.x + 60.0, 250.0));
        h.run_steps(2);
        wheel(&h, egui::MouseWheelUnit::Line, vec2(0.0, -1.0));
        h.run_steps(40);
        at.y - node(&h).y
    };
    let plain = scrolled(false);
    assert!(plain > 0.0);
    assert_eq!(scrolled(true), plain);
}

/// Scrolling that carries a node under the pointer keeps scrolling: it doesn't turn the band's Q. After a rest, the
/// wheel is the node's.
#[test]
fn scrolling_past_a_band_leaves_its_q_alone() {
    let mut h = cleanq_with_a_band(-6.0);
    let (start, before) = (node(&h), q(&h));
    let pointer = pos2(start.x, 250.0);
    h.hover_at(pointer);
    h.run_steps(1);
    let mut passed = false;
    for _ in 0..40 {
        wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -12.0));
        h.run_steps(2);
        passed |= node(&h).distance(pointer) < 10.0;
    }
    assert!(passed, "the node went under the pointer");
    assert_eq!(q(&h), before);
    h.run_steps(40);
    h.hover_at(node(&h));
    h.run_steps(1);
    wheel(&h, egui::MouseWheelUnit::Line, vec2(0.0, -1.0));
    h.run_steps(2);
    assert_ne!(q(&h), before, "a new turn on the node");
}

/// A sideways swipe is never quite level: begun on a node it scrolls, and doesn't turn the Q.
#[test]
fn a_sideways_swipe_on_a_band_leaves_its_q_alone() {
    let mut h = cleanq_with_a_band(0.0);
    let (at, before) = (node(&h), q(&h));
    assert!(screen(SMALL).contains(at));
    h.hover_at(at);
    h.run_steps(1);
    for _ in 0..40 {
        wheel(&h, egui::MouseWheelUnit::Point, vec2(-12.0, -3.0));
        h.run_steps(2);
    }
    assert_eq!(q(&h), before);
}

/// Tab to a control below the edge scrolls it into view.
#[test]
fn tab_brings_a_cleanq_control_into_view() {
    let mut h = cleanq_with_a_band(0.0);
    let shelf = |h: &Harness<'_, SoundApp>| h.get_by_label("Add a High Shelf").rect();
    assert!(!screen(SMALL).contains_rect(shelf(&h)));
    // Focus starts on the control before it.
    h.get_by_label("Add a Low Shelf").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Tab);
    h.run_steps(30);
    assert!(h.get_by_label("Add a High Shelf").is_focused());
    assert!(screen(SMALL).contains_rect(shelf(&h)), "{:?}", shelf(&h));
}

/// Dragging a panel that shows smaller than it is saved moves it, and keeps the saved size.
#[test]
fn moving_a_shrunk_panel_keeps_its_saved_size() {
    let saved = |h: &Harness<'_, SoundApp>| {
        let layout = h.state().ui.docking.layout();
        layout.floating.iter().find(|w| w.panels().any(|p| *p == Panel::PluginBrowser)).map(|w| w.rect).unwrap()
    };
    // As tall as the small screen, and wide enough to move the window sideways.
    let mut h = harness(vec2(1400.0, SMALL.y), |app| app.ui.show_plugin_browser = true);
    let before = saved(&h);
    let close = h.get_by_label("Close").rect();
    let grip = pos2(close.left() - 60.0, close.center().y);
    h.drag_at(grip);
    h.run_steps(2);
    // Down too: a drop at the area's top edge would dock it.
    let way = vec2(-80.0, 120.0);
    for step in 1..=10 {
        h.hover_at(grip + way * (step as f32 / 10.0));
        h.run_steps(1);
    }
    h.drop_at(grip + way);
    h.run_steps(4);
    let after = saved(&h);
    assert!(after.left() < before.left(), "it moved: {before:?} {after:?}");
    assert_eq!(after.size(), before.size());
}

/// The Plugin Browser opens larger than a small screen: it shows inside it, and keeps its size for a larger one.
#[test]
fn a_floating_panel_larger_than_the_screen_shows_inside_it() {
    let saved = |h: &Harness<'_, SoundApp>| {
        let layout = h.state().ui.docking.layout();
        layout.floating.iter().find(|w| w.panels().any(|p| *p == Panel::PluginBrowser)).map(|w| w.rect).unwrap()
    };
    let open = |size| harness(size, |app| app.ui.show_plugin_browser = true);
    let (small, wide) = (open(SMALL), open(vec2(1600.0, 1000.0)));
    let search = |h: &Harness<'_, SoundApp>| h.get_by_label("Search plugins and presets").rect();
    let close = |h: &Harness<'_, SoundApp>| h.get_by_label("Close").rect();
    for rect in [search(&small), close(&small)] {
        assert!(screen(SMALL).contains_rect(rect), "{rect:?} is on the screen");
    }
    // The handles sit on the window's edges, so its bottom edge is on the screen too.
    let handles: Vec<Rect> = small.get_all_by_label("Resize panel window").map(|n| n.rect()).collect();
    assert!(handles.iter().all(|r| r.center().y <= SMALL.y), "{handles:?}");
    assert!(search(&small).width() < search(&wide).width());
    assert_eq!(saved(&small), saved(&wide), "the saved size stays");
}

/// A swipe's first points lean any way: one that goes down turns the Q.
#[test]
fn a_swipe_down_that_starts_a_little_sideways_turns_the_q() {
    let mut h = cleanq_with_a_band(0.0);
    let (at, before) = (node(&h), q(&h));
    h.hover_at(at);
    h.run_steps(1);
    wheel(&h, egui::MouseWheelUnit::Point, vec2(2.0, -1.0));
    for _ in 0..30 {
        h.run_steps(1);
        wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -12.0));
    }
    h.run_steps(1);
    assert_ne!(q(&h), before);
}

/// The other way round: a sideways swipe whose first points go down still leaves the Q alone.
#[test]
fn a_sideways_swipe_that_starts_a_little_down_leaves_the_q_alone() {
    let mut h = cleanq_with_a_band(0.0);
    let (at, before) = (node(&h), q(&h));
    h.hover_at(at);
    h.run_steps(1);
    wheel(&h, egui::MouseWheelUnit::Point, vec2(-1.0, -2.0));
    for _ in 0..30 {
        h.run_steps(1);
        wheel(&h, egui::MouseWheelUnit::Point, vec2(-12.0, -3.0));
    }
    h.run_steps(1);
    assert_eq!(q(&h), before);
}

/// The arrow keys take a focused node below the edge of the screen: the view follows.
#[test]
fn the_view_follows_a_band_the_arrow_keys_move() {
    let mut h = cleanq_with_a_band(0.0);
    h.get_by_role_and_label(Role::Slider, "Band 1").focus();
    h.run_steps(2);
    for _ in 0..30 {
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(2);
    }
    h.run_steps(20);
    assert!(node(&h).y < SMALL.y, "{:?}", node(&h));
}

/// A notch over a node is all the node's, also when the pointer leaves it before the notch is smoothed out.
#[test]
fn a_notch_on_a_node_does_not_scroll_after_the_pointer_left_it() {
    let mut h = cleanq_with_a_band(0.0);
    let at = node(&h);
    h.hover_at(at);
    h.run_steps(1);
    wheel(&h, egui::MouseWheelUnit::Line, vec2(0.0, -1.0));
    h.step();
    h.hover_at(at + vec2(-80.0, 0.0));
    h.run_steps(20);
    assert_eq!(node(&h), at);
}

/// A swipe's first points are held back from the view: one that turns the Q doesn't scroll it.
#[test]
fn a_swipe_that_turns_the_q_does_not_scroll_cleanq_by_its_first_points() {
    let mut h = cleanq_with_a_band(0.0);
    let (at, before) = (node(&h), q(&h));
    h.hover_at(at);
    h.run_steps(1);
    wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -1.0));
    h.run_steps(1);
    wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -49.0));
    h.run_steps(20);
    assert_ne!(q(&h), before);
    assert_eq!(node(&h), at, "the graph stays");
}

/// Movement short of a way over one band doesn't count toward another.
#[test]
fn a_swipes_first_points_on_one_band_do_not_turn_the_next() {
    let mut h = harness(SMALL, |app| {
        let track = app.engine.session().tracks[0].id;
        let params = json!({"b01_on": 2.0, "b01_freq": 200.0, "b01_q": 1.0, "b02_on": 2.0, "b02_freq": 4000.0, "b02_q": 1.0});
        app.engine.execute("mix.insert", &json!({"track": track.0, "slot": 4, "plugin": "cleanq", "params": params})).unwrap();
        app.ui.plugin_windows = vec![(track, 4)];
    });
    let band = |h: &Harness<'_, SoundApp>, n: &str| h.get_by_role_and_label(Role::Slider, n).rect().center();
    let (a, b) = (band(&h, "Band 1"), band(&h, "Band 2"));
    h.hover_at(a);
    h.run_steps(1);
    wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -4.0));
    h.run_steps(1);
    h.hover_at(b);
    h.run_steps(1);
    wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -49.0));
    h.run_steps(20);
    assert_eq!(q_of(&h, "b02_q"), 1.0, "short of a notch on its own");
    assert!(band(&h, "Band 2").y < b.y, "the first band's points scroll the view, though the next one takes the wheel");
}

/// A swipe's first points on a band reach the view when it goes on off the band.
#[test]
fn a_swipes_first_points_scroll_cleanq_when_it_goes_on_beside_the_band() {
    let scrolled = |on_the_band: bool| {
        let mut h = cleanq_with_a_band(0.0);
        let at = node(&h);
        h.hover_at(at);
        h.run_steps(1);
        if on_the_band {
            wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -4.0));
            h.run_steps(1);
        }
        h.hover_at(pos2(at.x + 60.0, 250.0));
        h.run_steps(1);
        wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -4.0));
        h.run_steps(20);
        at.y - node(&h).y
    };
    assert!(scrolled(true) > scrolled(false));
}

/// A run that turned a Q and goes on over the ground scrolls: the next band it crosses keeps its Q.
#[test]
fn a_run_that_scrolled_beside_a_band_does_not_turn_the_next_one() {
    let mut h = harness(SMALL, |app| {
        let track = app.engine.session().tracks[0].id;
        let params = json!({"b01_on": 2.0, "b01_freq": 200.0, "b01_q": 1.0, "b02_on": 2.0, "b02_freq": 4000.0, "b02_q": 1.0});
        app.engine.execute("mix.insert", &json!({"track": track.0, "slot": 4, "plugin": "cleanq", "params": params})).unwrap();
        app.ui.plugin_windows = vec![(track, 4)];
    });
    let band = |h: &Harness<'_, SoundApp>, n: &str| h.get_by_role_and_label(Role::Slider, n).rect().center();
    let (a, b) = (band(&h, "Band 1"), band(&h, "Band 2"));
    h.hover_at(a);
    h.run_steps(1);
    wheel(&h, egui::MouseWheelUnit::Line, vec2(0.0, -1.0));
    h.run_steps(1);
    h.hover_at(pos2((a.x + b.x) / 2.0, a.y - 100.0));
    h.run_steps(1);
    // Up: the view is at its top already, so the next band stays where it is.
    wheel(&h, egui::MouseWheelUnit::Line, vec2(0.0, 1.0));
    h.run_steps(1);
    h.hover_at(b);
    h.run_steps(1);
    assert_eq!(band(&h, "Band 2"), b, "the band is still under the pointer");
    wheel(&h, egui::MouseWheelUnit::Line, vec2(0.0, -1.0));
    h.run_steps(2);
    assert_eq!(q_of(&h, "b02_q"), 1.0);
}

/// One frame of a swipe that only moves sideways doesn't end its turn of the Q.
#[test]
fn a_level_frame_in_a_swipe_does_not_stop_the_q() {
    let mut h = cleanq_with_a_band(0.0);
    let at = node(&h);
    h.hover_at(at);
    h.run_steps(1);
    for step in 0..60 {
        wheel(&h, egui::MouseWheelUnit::Point, if step % 17 == 9 { vec2(1.0, 0.0) } else { vec2(0.0, -5.0) });
        h.run_steps(1);
    }
    assert!(q(&h) < 0.75, "five notches: {}", q(&h));
    assert_eq!(node(&h), at, "the graph stays");
}

fn open_piano_roll(app: &mut SoundApp) {
    app.engine.execute("edit.select", &json!({"tracks": ["Keys"], "start": 0, "end": 1_000_000})).unwrap();
    app.ui.show_midi_editor = true;
}

/// At 125% on a small laptop the piano roll gives up rows, and its velocity lane stays on the screen.
#[test]
fn the_piano_roll_keeps_its_velocity_lane_in_sight() {
    let h = harness(vec2(1093.0, 576.0), open_piano_roll);
    let seen = h.output().shapes.iter().any(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text() == "Velocity" => shape.clip_rect.contains_rect(text.visual_bounding_rect()),
        _ => false,
    });
    assert!(seen);
}

/// On a screen where the MIDI Editor scrolls as a whole, the wheel over the notes scrolls the notes alone.
#[test]
fn the_wheel_over_the_notes_leaves_the_midi_editor_in_place() {
    let mut h = harness(SMALL, open_piano_roll);
    let toolbar = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Button, "Quantize").rect();
    let (at, rows) = (toolbar(&h), h.state().midi.view.scroll);
    // The top of the notes, below however many rows the toolbar takes.
    let notes = h.get_by(|n| n.role() == Role::Canvas && n.label().is_some_and(|l| l.starts_with("MIDI Editor: "))).rect();
    h.hover_at(notes.center_top() + vec2(0.0, 10.0));
    h.run_steps(1);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, -1.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    });
    h.run_steps(20);
    assert!(h.state().midi.view.scroll > rows, "the notes scroll");
    assert_eq!(toolbar(&h), at, "the editor stays");
}

/// A scroll that begins over the toolbar brings the velocities up, and leaves the notes where they are when they arrive
/// under the pointer.
#[test]
fn the_wheel_from_the_toolbar_reaches_the_velocities() {
    let mut h = harness(SMALL, open_piano_roll);
    let rows = h.state().midi.view.scroll;
    let toolbar = h.get_by_role_and_label(Role::Button, "Quantize").rect().center();
    h.hover_at(toolbar);
    h.run_steps(1);
    for _ in 0..30 {
        wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -12.0));
        h.run_steps(2);
    }
    h.run_steps(20);
    assert_eq!(h.state().midi.view.scroll, rows, "the notes stay");
    let seen = h.output().shapes.iter().any(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text() == "Velocity" => shape.clip_rect.contains_rect(text.visual_bounding_rect()),
        _ => false,
    });
    assert!(seen, "the velocities are in view");
}

/// Fingers on a trackpad (or the system's momentum after them): a start, `steps` moves of `each` points, and an end.
fn swipe(h: &mut Harness<'_, SoundApp>, source: egui::MouseWheelSource, steps: usize, each: f32) {
    use egui::TouchPhase::{End, Move, Start};
    let moves = std::iter::repeat_n((Move, each), steps);
    for (phase, y) in std::iter::once((Start, 0.0)).chain(moves).chain(std::iter::once((End, 0.0))) {
        h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, y), modifiers: egui::Modifiers::NONE, phase, source });
        h.run_steps(1);
    }
}

fn notes_rect(h: &Harness<'_, SoundApp>) -> Rect {
    h.get_by(|n| n.role() == Role::Canvas && n.label().is_some_and(|l| l.starts_with("MIDI Editor: "))).rect()
}

/// A new swipe over the notes scrolls them, also right after one beside them.
#[test]
fn a_new_swipe_over_the_notes_scrolls_them() {
    for size in [SMALL, vec2(1600.0, 1000.0)] {
        let mut h = harness(size, open_piano_roll);
        let toolbar = h.get_by_role_and_label(Role::Button, "Quantize").rect().center();
        h.hover_at(toolbar);
        h.run_steps(1);
        swipe(&mut h, egui::MouseWheelSource::Trackpad, 10, -8.0);
        let rows = h.state().midi.view.scroll;
        let notes = notes_rect(&h).intersect(screen(size)).center();
        h.hover_at(notes);
        h.run_steps(6);
        swipe(&mut h, egui::MouseWheelSource::Trackpad, 40, -8.0);
        assert!(h.state().midi.view.scroll > rows, "{size:?}: the notes scroll");
    }
}

/// The momentum of a swipe goes on where the fingers began, also when the notes have come under the pointer by then.
#[test]
fn the_momentum_of_a_swipe_from_the_toolbar_leaves_the_notes_alone() {
    let mut h = harness(SMALL, open_piano_roll);
    let rows = h.state().midi.view.scroll;
    let toolbar = h.get_by_role_and_label(Role::Button, "Double Length").rect().center_top() + vec2(0.0, 1.0);
    h.hover_at(toolbar);
    h.run_steps(1);
    // As far as the panel goes: with a wide system font the toolbar takes two lines, and the notes begin further down.
    swipe(&mut h, egui::MouseWheelSource::Trackpad, 10, -8.0);
    let notes = notes_rect(&h);
    assert!(notes.contains(toolbar), "the notes {notes:?} are under the pointer {toolbar:?}");
    swipe(&mut h, egui::MouseWheelSource::Momentum, 40, -8.0);
    assert_eq!(h.state().midi.view.scroll, rows, "the notes stay");
    // A new swipe there is the notes' own, with the pointer where it was.
    swipe(&mut h, egui::MouseWheelSource::Trackpad, 10, -8.0);
    assert!(h.state().midi.view.scroll > rows, "the notes scroll");
}

/// Where the whole editor fits, the panel has nothing to scroll: a short step from the piano keys to the notes is
/// enough for the wheel to turn them.
#[test]
fn a_short_step_from_the_keys_to_the_notes_is_enough_in_a_large_window() {
    let mut h = harness(vec2(1600.0, 1000.0), open_piano_roll);
    let notes = notes_rect(&h);
    h.hover_at(notes.left_center() - vec2(3.0, 0.0));
    h.run_steps(1);
    for _ in 0..5 {
        wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -8.0));
        h.run_steps(2);
    }
    let rows = h.state().midi.view.scroll;
    h.hover_at(notes.left_center() + vec2(3.0, 0.0));
    for _ in 0..5 {
        wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -8.0));
        h.run_steps(2);
    }
    assert!(h.state().midi.view.scroll > rows, "the notes scroll");
}

/// Wheel notches over the notes scroll them, also right after some beside them and without a pause between.
#[test]
fn the_wheel_scrolls_the_notes_once_the_pointer_is_taken_there() {
    for size in [SMALL, vec2(1600.0, 1000.0)] {
        let mut h = harness(size, open_piano_roll);
        let toolbar = h.get_by_role_and_label(Role::Button, "Quantize").rect().center();
        h.hover_at(toolbar);
        h.run_steps(1);
        for _ in 0..5 {
            wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -8.0));
            h.run_steps(2);
        }
        let rows = h.state().midi.view.scroll;
        let notes = notes_rect(&h).intersect(screen(size)).center();
        h.hover_at(notes);
        for _ in 0..10 {
            wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -8.0));
            h.run_steps(2);
        }
        assert!(h.state().midi.view.scroll > rows, "{size:?}: the notes scroll");
    }
}

/// A hand that slips a little on the mouse while the wheel turns doesn't hand the wheel to the notes.
#[test]
fn a_slip_of_the_mouse_keeps_the_wheel_from_the_toolbar_off_the_notes() {
    let mut h = harness(SMALL, open_piano_roll);
    let rows = h.state().midi.view.scroll;
    let toolbar = h.get_by_role_and_label(Role::Button, "Double Length").rect().center_top() + vec2(0.0, 1.0);
    for step in 0..30 {
        h.hover_at(toolbar + vec2(if step % 2 == 0 { 0.0 } else { 2.0 }, 0.0));
        wheel(&h, egui::MouseWheelUnit::Point, vec2(0.0, -12.0));
        h.run_steps(2);
    }
    let notes = notes_rect(&h);
    assert!(notes.contains(toolbar), "the notes {notes:?} are under the pointer {toolbar:?}");
    assert_eq!(h.state().midi.view.scroll, rows, "the notes stay");
}
