//! #2858: every insert slot a track has is in a section that the Mix window, the Edit window and
//! Track › Bypass Inserts can show or reach, so no plugin sits in a slot nobody sees.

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

fn ticked(app: &SoundApp, path: &str) -> bool {
    menus::item_state(app, path, menus::command_for_path(path, &menus::ui_aliases()).as_deref()).1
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
fn the_insert_sections_show_every_slot_five_at_a_time() {
    for (window, minimal, menu) in [
        ("window.mix", "View > Mix Window Views > Minimal", "View > Mix Window Views"),
        ("window.edit", "View > Edit Window Views > Minimal", "View > Edit Window Views"),
    ] {
        let mut app = full_track();
        app.run(window, json!({})).unwrap();
        let vox = app.engine.session().tracks[0].id.0;
        app.run("track.height", json!({"tracks": [vox], "height": "jumbo"})).unwrap();
        pick(&mut app, minimal);
        let mut h = harness(app);
        assert!(shown(&h).is_empty(), "{menu}: Minimal hides the inserts");
        let mut seen = Vec::new();
        for item in insert_items(menu) {
            pick(h.state_mut(), &item);
            h.run_steps(4);
            let now = shown(&h);
            assert_eq!(now.len(), 5, "{item} shows its five slots: {now:?}");
            assert!(ticked(h.state(), &item), "{item} is ticked while it shows");
            seen.extend(now);
            pick(h.state_mut(), &item);
            h.run_steps(4);
            assert!(shown(&h).is_empty(), "{item} hides them again");
            assert!(!ticked(h.state(), &item), "{item} is no longer ticked");
        }
        assert_eq!(seen, (0..INSERT_SLOTS).collect::<Vec<_>>(), "{menu}: every slot is in one section, in order");
        pick(h.state_mut(), &format!("{menu} > All"));
        h.run_steps(4);
        assert_eq!(shown(&h).len(), INSERT_SLOTS, "{menu}: All shows every slot");
    }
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

/// A plugin put in the first free slot, as the Plugin Browser and agents do, opens the section that slot is in.
#[test]
fn a_plugin_in_a_hidden_section_shows_that_section() {
    for window in ["window.mix", "window.edit"] {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"name": "Vox"})).unwrap();
        let vox = app.engine.session().tracks[0].id.0;
        app.run("track.height", json!({"tracks": [vox], "height": "jumbo"})).unwrap();
        app.run(window, json!({})).unwrap();
        if window == "window.edit" {
            app.run("view.edit_inserts_ae", json!({"value": true})).unwrap();
        }
        let mut h = harness(app);
        for slot in 0..6 {
            assert_eq!(shown(&h).len(), 5, "{window}: only A-E before slot {slot}");
            let reply = h.state_mut().run("mix.insert", json!({"track": vox, "plugin": "gain"})).unwrap();
            assert_eq!(reply["slot"], slot);
            assert_eq!(reply["shown_section"].is_string(), slot == 5, "{window}: only the sixth plugin opens a section");
            h.run_steps(4);
        }
        assert_eq!(shown(&h), (0..10).collect::<Vec<_>>(), "{window}: the sixth plugin shows F-J too");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        let inserts = &h.state().engine.session().tracks[0].mixer.inserts;
        assert_eq!(inserts.iter().flatten().count(), 5, "{window}: one Undo takes back the plugin");
    }
}

/// The status line, which a screen reader hears, names the windows the section opened in.
#[test]
fn the_message_names_the_windows_a_section_opened_in() {
    for (mix_shows_fj, edit_shows_ae, said) in [
        (false, false, "Inserts F-J now shown in the Mix window"),
        (true, true, "Inserts F-J now shown in the Edit window"),
        (false, true, "Inserts F-J now shown in the Mix and Edit windows"),
    ] {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"name": "Vox"})).unwrap();
        if mix_shows_fj {
            app.run("view.mix_section", json!({"section": "inserts_fj"})).unwrap();
        }
        app.run("view.edit_inserts_ae", json!({"value": edit_shows_ae})).unwrap();
        app.run("mix.insert", json!({"track": "Vox", "slot": "f", "plugin": "gain"})).unwrap();
        assert_eq!(app.ui.status, said);
        assert!(harness(app).query_all_by_label(said).count() > 0, "{said}: not in the accessibility tree");
    }
}

/// With every insert section hidden, a plugin opens none: hiding them all was a choice.
#[test]
fn a_plugin_shows_no_section_where_all_inserts_are_hidden() {
    for (window, minimal) in [("window.mix", "View > Mix Window Views > Minimal"), ("window.edit", "View > Edit Window Views > Minimal")] {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"name": "Vox"})).unwrap();
        app.run(window, json!({})).unwrap();
        pick(&mut app, minimal);
        app.run("mix.insert", json!({"track": "Vox", "slot": "f", "plugin": "gain"})).unwrap();
        assert!(shown(&harness(app)).is_empty(), "{window}");
    }
}
