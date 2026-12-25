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
