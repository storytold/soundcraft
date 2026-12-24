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

/// The wheel over a band's node turns its Q and leaves the scrolled graph where it is, also in the passes after a notch.
#[test]
fn the_wheel_over_a_node_does_not_scroll_cleanq() {
    let mut h = harness(SMALL, |app| {
        let track = app.engine.session().tracks[0].id;
        app.engine.execute("mix.insert", &json!({"track": track.0, "slot": 4, "plugin": "cleanq", "params": {"b01_on": 2.0}})).unwrap();
        app.ui.plugin_windows = vec![(track, 4)];
    });
    let node = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Slider, "Band 1").rect().center();
    let at = node(&h);
    assert!(screen(SMALL).contains(at));
    h.hover_at(at);
    h.run_steps(1);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, -1.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    });
    h.run_steps(20);
    let insert = h.state().engine.session().tracks[0].mixer.inserts[4].clone().unwrap();
    assert!(insert.params.contains_key("b01_q"), "the notch turned the Q");
    assert_eq!(node(&h), at, "the graph stays");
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
