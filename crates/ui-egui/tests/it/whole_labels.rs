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
fn the_ruler_names_are_whole_beside_the_selectors() {
    use egui_kittest::kittest::Queryable;
    for scale in SCALES {
        let h = harness(scale, |_| {});
        for name in ["Bars", "Beats", "Min:Secs", "Markers"] {
            assert_whole(&h, name);
        }
        let mut texts = Vec::new();
        h.output().shapes.iter().for_each(|s| collect(&s.shape, s.clip_rect, &mut texts));
        for selector in ["Rulers", "Views"] {
            let key = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, selector).rect();
            let covered = texts.iter().find(|(_, t)| key.intersects(t.visual_bounding_rect()));
            assert!(covered.is_none(), "{selector} covers {:?}", covered.map(|(_, t)| t.galley.text().to_owned()));
        }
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

/// The ruler selector is beside the main ruler, and stays in reach on another one while a command has that one hidden.
#[test]
fn the_ruler_selector_is_beside_the_main_ruler() {
    use egui_kittest::kittest::Queryable;
    // The toolbar has a "Tempo" too, so any text of that name on the selector's row will do.
    let beside = |h: &Harness<'_, SoundApp>, name: &str, row: egui::Rangef| {
        let mut texts = Vec::new();
        h.output().shapes.iter().for_each(|s| collect(&s.shape, s.clip_rect, &mut texts));
        texts.iter().any(|(_, t)| t.galley.text() == name && row.contains(t.visual_bounding_rect().center().y))
    };
    for (main, hidden, on) in [
        ("bars_beats", &[][..], "Beats"),
        ("min_secs", &[][..], "Min:Secs"),
        ("bars_beats", &["bars_beats"][..], "Min:Secs"),
        ("bars_beats", &["bars_beats", "min_secs", "meter"][..], "Tempo"),
    ] {
        let h = harness(1.0, |app| {
            app.run("view.main_counter", json!({"format": main})).unwrap();
            for ruler in hidden {
                app.run("view.ruler", json!({"ruler": ruler, "visible": false})).unwrap();
            }
        });
        let selector = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Rulers").rect();
        assert!(beside(&h, on, selector.y_range()), "{main} is main, with {hidden:?} hidden it is beside {on}: {selector:?}");
    }
}

/// The ruler selector shows and hides rulers, all but the main one, and stays open for the next.
#[test]
fn the_ruler_selector_shows_and_hides_rulers() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut h = harness(1.0, |app| {
        app.run("view.main_counter", json!({"format": "bars_beats"})).unwrap();
    });
    let shown = |h: &Harness<'_, SoundApp>, id: &str| h.state().engine.session().edit.rulers.iter().any(|r| r == id);
    h.get_by_role_and_label(Role::ComboBox, "Rulers").click();
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::CheckBox, "Bars|Beats").accesskit_node().is_disabled(), "the main ruler can't be hidden here");
    for (id, name) in [("min_secs", "Min:Secs"), ("samples", "Samples"), ("markers2", "Markers 2"), ("timecode2", "Timecode 2")] {
        let before = shown(&h, id);
        h.get_by_role_and_label(Role::CheckBox, name).click();
        h.run_steps(3);
        assert_ne!(shown(&h, id), before, "{name}");
    }
}

/// With columns beside the track headers, the + keys of the rulers sit past them, by the timeline.
#[test]
fn the_add_keys_of_the_rulers_are_right_of_the_columns() {
    use egui_kittest::kittest::Queryable;
    let h = harness(1.0, |app| {
        app.run("view.edit_sends_ae", json!({"value": true})).unwrap();
    });
    let mut texts = Vec::new();
    h.output().shapes.iter().for_each(|s| collect(&s.shape, s.clip_rect, &mut texts));
    let title = texts.iter().find(|(_, t)| t.galley.text() == "SENDS A-E").expect("the column's title").1.visual_bounding_rect();
    for add in ["Add Tempo Change", "Add Meter Change", "Add Marker"] {
        let key = h.get_by_label(add).rect();
        assert!(key.center().x > title.max.x, "{add} at {key:?}, the column's title at {title:?}");
    }
}

/// A click on a timebase ruler's name makes it the main time scale.
#[test]
fn a_rulers_name_makes_it_the_main_one() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut h = harness(1.0, |_| {});
    for (name, id) in [("Min:Secs", "min_secs"), ("Bars|Beats", "bars_beats")] {
        h.get_by_role_and_label(Role::RadioButton, name).click();
        h.run_steps(3);
        assert_eq!(h.state().engine.session().edit.main_counter.id(), id);
    }
}

/// The ruler selector's menu stays open for the next choice, and where it was opened: hiding a ruler above the main one
/// moves the selector's row, but a second click at the same place is still for the same ruler.
#[test]
fn two_clicks_at_one_place_of_the_ruler_selector_are_for_one_ruler() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut h = harness(1.0, |app| {
        app.run("view.ruler_all", json!({})).unwrap();
        app.run("view.main_counter", json!({"format": "timecode"})).unwrap();
    });
    let shown = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.rulers.clone();
    let before = shown(&h);
    h.get_by_role_and_label(Role::ComboBox, "Rulers").click();
    h.run_steps(4);
    let at = h.get_by_role_and_label(Role::CheckBox, "Bars|Beats").rect().center();
    for hidden in [true, false] {
        h.hover_at(at);
        h.run_steps(1);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.run_steps(1);
        }
        h.run_steps(4);
        assert_eq!(!shown(&h).iter().any(|r| r == "bars_beats"), hidden);
    }
    assert_eq!(shown(&h), before, "Bars|Beats was hidden and shown again");
}
