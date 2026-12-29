//! #2858: every insert slot a track has is one that the Mix window and Track › Bypass Inserts can
//! show or reach, so no plugin sits in a slot nobody sees.

use egui::vec2;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_model::INSERT_SLOTS;
use soundcraft_ui_egui::{Services, SoundApp, menus};

type Harness = egui_kittest::Harness<'static, SoundApp>;

/// A track "Vox" with a Gain in every insert slot.
fn full_track() -> SoundApp {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Vox"})).unwrap();
    let vox = app.engine.session().tracks[0].id.0;
    for slot in 0..INSERT_SLOTS {
        app.run("mix.insert", json!({"track": vox, "slot": slot, "plugin": "gain"})).unwrap();
    }
    app.run("edit.select", json!({"tracks": [vox], "exact": true})).unwrap();
    app
}

fn harness(app: SoundApp) -> Harness {
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1800.0, 1400.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

/// The Inserts items of one menu, in menu order.
fn insert_items(menu: &str) -> Vec<String> {
    fn find<'a>(nodes: &'a [menus::MenuNode], path: &str) -> Option<&'a menus::MenuNode> {
        nodes.iter().find_map(|n| if n.path == path { Some(n) } else { find(&n.children, path) })
    }
    let tree = menus::tree();
    let node = find(&tree, menu).unwrap_or_else(|| panic!("no menu {menu}"));
    node.children.iter().map(|n| n.path.clone()).filter(|p| p.contains("> Inserts ")).collect()
}

fn pick(app: &mut SoundApp, path: &str) {
    let id = menus::command_for_path(path, &menus::ui_aliases()).unwrap_or_else(|| panic!("{path} has no command"));
    assert!(menus::item_state(app, path, Some(&id)).0, "{path} is disabled");
    menus::invoke_menu(app, &id, path);
}

/// The insert slots of Vox shown now.
fn shown(h: &Harness) -> Vec<usize> {
    (0..INSERT_SLOTS).filter(|s| h.query_all_by_label(&format!("Insert {} for Vox", char::from(b'A' + *s as u8))).count() > 0).collect()
}

#[test]
fn bypass_inserts_reaches_every_slot_five_at_a_time() {
    let mut app = full_track();
    let bypassed = |app: &SoundApp| -> Vec<usize> {
        let inserts = &app.engine.session().tracks[0].mixer.inserts;
        inserts.iter().enumerate().filter(|(_, i)| i.as_ref().is_some_and(|i| i.bypass)).map(|(k, _)| k).collect()
    };
    for (n, item) in insert_items("Track > Bypass Inserts").iter().enumerate() {
        pick(&mut app, item);
        assert_eq!(bypassed(&app), (0..(n + 1) * 5).collect::<Vec<_>>(), "after {item}");
    }
    assert_eq!(bypassed(&app).len(), INSERT_SLOTS);
}

/// The console lists its rows in one cell, and a plugin put past them, as the Plugin Browser does, is brought in view.
#[test]
fn a_plugin_past_the_rows_shown_comes_in_view() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Vox"})).unwrap();
    app.run("window.mix", json!({})).unwrap();
    let mut h = harness(app);
    for slot in 0..6 {
        assert_eq!(shown(&h).len(), 5, "before slot {slot}");
        assert_eq!(h.state_mut().run("mix.insert", json!({"track": "Vox", "plugin": "gain"})).unwrap()["slot"], slot);
        h.run_steps(4);
    }
    assert_eq!(shown(&h), (0..6).collect::<Vec<_>>());
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(h.state().engine.session().tracks[0].mixer.inserts.iter().flatten().count(), 5, "one Undo takes back the plugin");
}

/// With the inserts hidden, a plugin opens nothing: hiding them was a choice.
#[test]
fn a_plugin_shows_no_section_where_all_inserts_are_hidden() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Vox"})).unwrap();
    app.run("window.mix", json!({})).unwrap();
    pick(&mut app, "View > Mix Window Views > Minimal");
    app.run("mix.insert", json!({"track": "Vox", "slot": "f", "plugin": "gain"})).unwrap();
    assert!(shown(&harness(app)).is_empty());
}

/// The Edit window has no insert or send column: the console has them.
#[test]
fn the_edit_window_has_no_insert_or_send_column() {
    let mut app = full_track();
    app.run("window.edit", json!({})).unwrap();
    pick(&mut app, "View > Edit Window Views > All");
    let h = harness(app);
    assert!(shown(&h).is_empty() && h.query_all_by_label_contains("Send A").count() == 0);
    assert!(insert_items("View > Edit Window Views").is_empty());
}
