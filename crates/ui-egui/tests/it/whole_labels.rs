//! Short texts that have room beside them are painted whole, at every interface scale.
use egui::epaint::TextShape;
use egui::{Rect, Shape, vec2};
use egui_kittest::Harness;
use serde_json::json;
use soundcraft_ui_egui::preferences::PreferencesPage;
use soundcraft_ui_egui::{Services, SoundApp};

/// Draw the demo session at `scale`, after `set_up`.
fn harness(scale: f32, set_up: impl FnOnce(&mut SoundApp)) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    set_up(&mut app);
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1920.0 / scale, 1080.0 / scale))
        .with_pixels_per_point(scale)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(8);
    h
}

fn collect<'a>(shape: &'a Shape, clip: Rect, out: &mut Vec<(Rect, &'a TextShape)>) {
    match shape {
        Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, clip, out)),
        Shape::Text(text) => out.push((clip, text)),
        _ => {}
    }
}

/// `text` is painted, and nowhere cut at its left or right edge or shortened with "…".
fn assert_whole(h: &Harness<'_, SoundApp>, text: &str) {
    let mut texts = Vec::new();
    h.output().shapes.iter().for_each(|s| collect(&s.shape, s.clip_rect, &mut texts));
    texts.retain(|(_, shape)| shape.galley.text() == text);
    assert!(!texts.is_empty(), "{text:?} is painted");
    for (clip, shape) in texts {
        let ink = shape.visual_bounding_rect();
        assert!(!shape.galley.elided, "{text:?} is shortened");
        assert!(clip.left() - 0.5 <= ink.left() && ink.right() <= clip.right() + 0.5, "{text:?} is cut off: {ink:?} in {clip:?}");
    }
}

/// The name in every name field of the Memory Locations window, and where the field is.
fn name_fields(h: &Harness<'_, SoundApp>) -> Vec<(String, Rect)> {
    use egui_kittest::kittest::{NodeT, Queryable};
    h.query_all_by_role_and_label(egui::accesskit::Role::TextInput, "Name")
        .map(|n| (n.accesskit_node().value().unwrap_or_default(), n.rect()))
        .collect()
}

const SCALES: [f32; 3] = [1.0, 1.25, 1.5];

#[test]
fn memory_locations_show_whole_marker_names() {
    for scale in SCALES {
        let h = harness(scale, |app| {
            // The first marker has room for its name on the ruler too, so only the window can cut it.
            app.run("markers.edit", json!({"number": 1, "rename": "Second Intro"})).unwrap();
            app.run("window.memory_locations", json!({"value": true})).unwrap();
        });
        assert_whole(&h, "Second Intro");
    }
    // A longer one gets more room.
    let h = harness(1.0, |app| {
        app.run("markers.edit", json!({"number": 1, "rename": "Second Intro, slow"})).unwrap();
        app.run("window.memory_locations", json!({"value": true})).unwrap();
    });
    // Inside the name field: the ruler paints the name whole as well.
    let field = name_fields(&h).into_iter().find(|(name, _)| name == "Second Intro, slow").expect("the marker has a name field").1;
    let mut texts = Vec::new();
    h.output().shapes.iter().for_each(|s| collect(&s.shape, s.clip_rect, &mut texts));
    let in_field = |(clip, t): &&(Rect, &TextShape)| {
        let ink = t.visual_bounding_rect();
        t.galley.text() == "Second Intro, slow" && field.contains_rect(ink) && clip.contains_rect(ink)
    };
    assert!(texts.iter().any(|t| in_field(&t)), "the window shows the longer name whole");
}

#[test]
fn the_views_selector_shows_its_whole_name() {
    for scale in SCALES {
        assert_whole(&harness(scale, |_| {}), "Views");
    }
}

/// The key is too narrow for "touch/latch", so it paints the Mix window's short form and keeps the
/// whole name for screen readers.
#[test]
fn a_track_header_shows_touch_latch_whole() {
    use egui_kittest::kittest::{NodeT, Queryable};
    for scale in SCALES {
        let h = harness(scale, |app| {
            app.run("mix.automation_mode", json!({"track": "Kick", "mode": "touch/latch"})).unwrap();
        });
        assert_whole(&h, "t/l");
        let key = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Automation mode for Kick");
        assert_eq!(key.accesskit_node().value().as_deref(), Some("touch/latch"));
    }
}

#[test]
fn a_long_preference_value_is_whole() {
    for scale in SCALES {
        let h = harness(scale, |app| {
            // The value belongs to a setting that isn't available yet, and those can be hidden.
            app.run("ui.set", json!({"show_unavailable_preferences": true})).unwrap();
            app.ui.show_preferences = true;
            app.ui.preferences_page = PreferencesPage::Metering;
        });
        assert_whole(&h, "100 dB in 1.00 s");
    }
}

/// One selection in the list, and every row still has its delete button in the window at its default size.
#[test]
fn a_selection_location_leaves_the_delete_buttons_in_the_window() {
    use egui_kittest::kittest::Queryable;
    for counter in ["bars_beats", "timecode"] {
        let mut h = harness(1.0, |app| {
            app.run("view.main_counter", json!({"format": counter})).unwrap();
            app.run("markers.add", json!({"name": "Scene", "kind": "selection", "start": 480_000, "end": 960_000})).unwrap();
            app.run("window.memory_locations", json!({"value": true})).unwrap();
        });
        // Every frame: the name field settles instead of going back and forth.
        let first = name_fields(&h);
        for _ in 0..6 {
            let buttons: Vec<Rect> = h.query_all_by_label_contains("Delete marker").map(|n| n.rect()).collect();
            let rows = h.state().engine.session().markers.len();
            assert_eq!(buttons.len(), rows, "{counter}: a delete button for every row");
            // A button's bounds are its part in view, with no height when it is scrolled out. Whole: each
            // is as wide and as high as the tallest one.
            let side = buttons.iter().map(|b| b.height()).fold(0.0, f32::max);
            let whole = |b: &Rect| b.width() >= side - 0.5 && b.height() >= side - 0.5;
            assert!(side > 0.0 && buttons.iter().all(whole), "{counter}: visible parts of the delete buttons: {buttons:?}");
            assert_eq!(name_fields(&h), first, "{counter}: the name fields stay as they are");
            h.run_steps(1);
        }
    }
}

/// The list is wider than its window: a delete button out of view is scrolled there when the keyboard moves to it.
#[test]
fn a_delete_button_the_keyboard_moves_to_comes_into_view() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(1.0, |app| {
        app.run("track.rename", json!({"track": "Kick", "name": "A track with quite a long name"})).unwrap();
        app.run("markers.add", json!({"name": "Scene", "track": "A track with quite a long name", "start": 480_000})).unwrap();
        app.run("window.memory_locations", json!({"value": true})).unwrap();
    });
    let visible = |h: &Harness<'_, SoundApp>| h.query_all_by_label_contains("Delete marker").map(|n| n.rect().width()).fold(0.0, f32::max);
    let before = visible(&h);
    h.query_all_by_label_contains("Delete marker").next().unwrap().focus();
    h.run_steps(8);
    assert!(before < 20.0 && visible(&h) > 20.0, "visible width before {before} and after {}", visible(&h));
}
