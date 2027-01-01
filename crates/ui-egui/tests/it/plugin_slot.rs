//! The slot panel an empty insert slot opens: the grouping and view it keeps, the slots it refuses, and the hand-off
//! to the full browser.
use crate::plugin_browser::{app, harness, press, unique_effect};
use egui::Event;
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::plugin_browser::Target;
use soundcraft_ui_egui::plugin_slot::{Group, View};

fn voice(h: &egui_kittest::Harness<'_, soundcraft_ui_egui::SoundApp>) -> soundcraft_model::TrackId {
    h.state().engine.session().tracks.iter().find(|t| t.name == "Voice").unwrap().id
}

#[test]
fn a_filled_slot_is_refused_and_the_panel_stays_closed() {
    let mut h = harness(app(true));
    h.state_mut().run("mix.insert", json!({"plugin": unique_effect().0, "slot": 1})).unwrap();
    let err = h.state_mut().run("ui.plugin_slot", json!({"slot": 1})).unwrap_err();
    assert!(err.contains("not empty"), "{err}");
    assert!(!h.state().ui.show_plugin_slot);
    h.state_mut().run("ui.plugin_slot", json!({"slot": 2})).unwrap();
    h.run_steps(3);
    assert!(h.state().ui.show_plugin_slot, "an empty slot opens it");
    assert_eq!(h.state().plugin_slot.slot, Some((voice(&h), 2)));
}

/// A `track` that is there but isn't a track id is refused, never taken as the selected track.
#[test]
fn a_mistyped_track_is_refused_not_taken_as_the_selected_one() {
    let mut h = harness(app(true));
    for track in [json!("1"), json!(1.5), json!(-1)] {
        let err = h.state_mut().run("ui.plugin_slot", json!({"track": track, "slot": 0})).unwrap_err();
        assert!(err.contains("track"), "{track}: {err}");
    }
    assert!(!h.state().ui.show_plugin_slot, "the panel stays closed");
    assert_eq!(h.state().plugin_slot.slot, None);
}

#[test]
fn group_by_and_the_view_are_kept_through_the_engine() {
    let dir = std::env::temp_dir().join(format!("sc-plugin-slot-view-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut a = app(true);
    a.engine.set_settings_dir(&dir);
    let mut h = harness(a);
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(4);
    h.get_by_role_and_label(Role::RadioButton, "Maker").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::RadioButton, "Grid view").click();
    h.run_steps(3);
    assert_eq!((h.state().plugin_slot.group, h.state().plugin_slot.view), (Group::Maker, View::Grid));
    let views = h.state_mut().engine.execute("plugins.settings", &json!({})).unwrap()["views"].clone();
    assert_eq!((views["slot_group"].as_str(), views["slot_view"].as_str()), (Some("maker"), Some("grid")), "the engine keeps them: {views}");
    // Another run of the app opens the panel the same way.
    let mut b = app(true);
    b.engine.set_settings_dir(&dir);
    let mut h = harness(b);
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(3);
    assert_eq!((h.state().plugin_slot.group, h.state().plugin_slot.view), (Group::Maker, View::Grid));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn full_browser_carries_the_slot_and_the_search() {
    let mut h = harness(app(true));
    h.state_mut().run("ui.plugin_slot", json!({"slot": 3})).unwrap();
    h.run_steps(4);
    h.event(Event::Text("comp".into()));
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Full browser").click();
    h.run_steps(4);
    let s = h.state();
    assert!(s.ui.show_plugin_browser, "the floating browser takes over the pick");
    assert!(s.ui.show_plugin_slot, "the docked panel stays in its tab");
    assert_eq!(s.plugin_browser.search, "comp");
    assert_eq!(s.plugin_browser.target, Some(Target::Insert(voice(&h), 3)), "what is picked there still goes in slot D");
}

#[test]
fn a_slot_filled_while_the_panel_was_open_is_not_replaced() {
    let mut h = harness(app(true));
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(4);
    let (first, _) = unique_effect();
    // Filled from elsewhere (the quick menu, an agent) while the panel waits.
    h.state_mut().run("mix.insert", json!({"plugin": first, "slot": 0})).unwrap();
    h.run_steps(2);
    let other = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument && p.id != first).unwrap();
    h.event(Event::Text(other.name.into()));
    h.run_steps(3);
    crate::plugin_browser::press(&mut h, egui::Key::ArrowDown);
    crate::plugin_browser::press(&mut h, egui::Key::Enter);
    h.run_steps(3);
    let slot = h.state().engine.session().track(voice(&h)).unwrap().mixer.inserts[0].clone().unwrap();
    assert_eq!(slot.plugin, first, "the insert made meanwhile stays");
    assert!(h.state().plugin_slot.note.contains("no longer empty"), "{}", h.state().plugin_slot.note);
}

#[test]
fn an_insert_from_the_panel_leaves_the_browser_aimed_where_it_was() {
    let mut h = harness(app(true));
    let v = voice(&h);
    h.state_mut().plugin_browser.open_for(Target::Insert(v, 4));
    h.state_mut().ui.show_plugin_browser = true;
    h.run_steps(3);
    h.state_mut().run("ui.plugin_slot", json!({"slot": 1})).unwrap();
    h.run_steps(4);
    let name = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap().name;
    h.event(Event::Text(name.into()));
    h.run_steps(3);
    crate::plugin_browser::press(&mut h, egui::Key::ArrowDown);
    crate::plugin_browser::press(&mut h, egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().engine.session().track(v).unwrap().mixer.inserts[1].is_some(), "the panel's slot is filled");
    assert_eq!(h.state().plugin_browser.target, Some(Target::Insert(v, 4)), "the browser still inserts into slot E");
}

#[test]
fn opening_the_browser_from_the_window_menu_forgets_an_old_slot() {
    let mut h = harness(app(true));
    let v = voice(&h);
    h.state_mut().plugin_browser.open_for(Target::Insert(v, 2));
    h.state_mut().ui.show_plugin_browser = true;
    h.run_steps(2);
    h.state_mut().run("window.plugin_browser", json!({})).unwrap();
    h.run_steps(2);
    assert!(!h.state().ui.show_plugin_browser);
    h.state_mut().run("window.plugin_browser", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(h.state().plugin_browser.target, None, "a pick now goes to the selected track, not the slot it was opened from");
}

#[test]
fn grid_view_keeps_preset_matches_to_pick() {
    let dir = std::env::temp_dir().join(format!("sc-slot-grid-presets-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let p = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
    let folder = dir.join(soundcraft_ui_egui::preset_folder_name(p.id));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("Zebra Vox.json"), b"{}").unwrap();
    let mut a = app(true);
    a.preset_dir = Some(dir.clone());
    let mut h = harness(a);
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(4);
    h.event(Event::Text("zebra".into()));
    h.run_steps(3);
    assert!(h.query_by_label_contains("preset Zebra Vox").is_some(), "the list shows the matching preset");
    h.get_by_role_and_label(Role::RadioButton, "Grid view").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("preset Zebra Vox").is_some(), "the matching preset can still be picked in the grid");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn full_browser_does_not_aim_at_a_slot_filled_meanwhile() {
    let mut h = harness(app(true));
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(4);
    let (first, _) = unique_effect();
    h.state_mut().run("mix.insert", json!({"plugin": first, "slot": 0})).unwrap();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Full browser").click();
    h.run_steps(4);
    assert!(h.state().ui.show_plugin_browser, "the browser still opens");
    assert_eq!(h.state().plugin_browser.target, None, "but not aimed at the filled slot, where an insert would replace it");
    assert!(h.state().plugin_browser.note.contains("no longer empty"), "{}", h.state().plugin_browser.note);
}

/// Escape on a group heading or on a chip, a switch or a button goes back to the search too: let go of there, the
/// keyboard would be the Edit window's, and Backspace would clear the selected clips.
#[test]
fn escape_anywhere_in_the_panel_goes_back_to_the_search() {
    let services = soundcraft_ui_egui::Services::default();
    let mut h = harness(soundcraft_ui_egui::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services));
    let clips = |h: &egui_kittest::Harness<'_, soundcraft_ui_egui::SoundApp>| {
        h.state().engine.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>()
    };
    let track = h.state().engine.session().tracks[0].id;
    h.state_mut().run("edit.select_all", json!({})).unwrap();
    h.state_mut().run("ui.plugin_slot", json!({"track": track.0, "slot": 7})).unwrap();
    h.run_steps(4);
    let before = clips(&h);
    let search = Some(soundcraft_ui_egui::plugin_slot::search_id());
    let heading = h.query_all_by_role(Role::Button).filter_map(|n| n.accesskit_node().label()).find(|l| l.ends_with(" plugins"));
    let controls = [
        (Role::Button, heading.expect("the first group's heading")),
        (Role::Button, "★ Favorites".into()),
        (Role::ComboBox, "Category".into()),
        (Role::RadioButton, "Maker".into()),
        (Role::RadioButton, "Grid view".into()),
        (Role::Button, "Full browser".into()),
    ];
    for (role, name) in controls {
        h.get_by_role_and_label(role, &name).focus();
        h.run_steps(2);
        assert_ne!(h.ctx.memory(egui::Memory::focused), search, "{name} has the keyboard");
        press(&mut h, egui::Key::Escape);
        h.run_steps(2);
        let back = h.ctx.memory(egui::Memory::focused);
        press(&mut h, egui::Key::Backspace);
        assert_eq!((back, clips(&h)), (search, before), "Escape on {name}, then Backspace");
    }
    // An entry of the open Category list too: the list closes with it.
    h.get_by_role_and_label(Role::ComboBox, "Category").focus();
    h.run_steps(2);
    let button = h.ctx.memory(egui::Memory::focused);
    press(&mut h, egui::Key::Space);
    h.run_steps(3);
    press(&mut h, egui::Key::ArrowDown);
    h.run_steps(3);
    let entry = h.ctx.memory(egui::Memory::focused);
    assert!(entry.is_some() && entry != button && entry != search, "an entry has the keyboard: {entry:?}");
    press(&mut h, egui::Key::Escape);
    h.run_steps(2);
    let back = h.ctx.memory(egui::Memory::focused);
    press(&mut h, egui::Key::Backspace);
    assert_eq!((back, clips(&h)), (search, before), "Escape on an entry of the Category list, then Backspace");
}

#[test]
fn an_empty_slot_brings_the_docked_panel_from_behind_clips_aimed_at_it() {
    use craft_behavior::dock::PanelState;
    use soundcraft_ui_egui::docking::Panel;
    let state = |h: &egui_kittest::Harness<'_, soundcraft_ui_egui::SoundApp>, p: Panel| h.state().ui.docking.layout().panel_state(&p);
    let mut h = harness(app(true));
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(4);
    let layout = h.state().ui.docking.layout();
    assert!(!layout.floating.iter().any(|w| w.contains(&Panel::PluginSlot)), "docked, not floating");
    assert_eq!(state(&h, Panel::PluginSlot), PanelState::Front);
    assert_eq!(state(&h, Panel::Clips), PanelState::Open, "Clips is the tab behind it, in the same group");
    h.state_mut().run("ui.dock", json!({"operation": "activate", "panel": "clips"})).unwrap();
    h.run_steps(3);
    assert_eq!(state(&h, Panel::PluginSlot), PanelState::Open);
    // Another empty slot brings the tab forward, aimed at that slot, with the keyboard in its search.
    h.state_mut().run("ui.plugin_slot", json!({"slot": 2})).unwrap();
    h.run_steps(4);
    assert_eq!(state(&h, Panel::PluginSlot), PanelState::Front);
    assert_eq!(h.state().plugin_slot.slot, Some((voice(&h), 2)));
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(soundcraft_ui_egui::plugin_slot::search_id()));
}

#[test]
fn with_no_slot_aimed_at_the_docked_panel_says_so_and_inserts_on_the_first_free_slot() {
    let mut h = harness(app(true));
    let (first, _) = unique_effect();
    h.state_mut().run("mix.insert", json!({"plugin": first, "slot": 0})).unwrap();
    h.state_mut().run("ui.plugin_slot", json!({})).unwrap();
    h.run_steps(4);
    assert_eq!(h.state().plugin_slot.slot, None);
    assert!(h.query_by_label_contains("No slot picked").is_some(), "the panel says where an insert goes");
    let (_, name) = unique_effect();
    h.event(Event::Text(name.clone()));
    h.run_steps(3);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    let t = h.state().engine.session().track(voice(&h)).unwrap().mixer.inserts.clone();
    assert!(t.get(1).is_some_and(Option::is_some), "the first free slot (B) took it");
    assert!(h.state().ui.show_plugin_slot, "the docked panel stays");
}

/// A user preset folder holding `name` for each of `plugins`, and an app that reads it.
fn with_presets(tag: &str, plugins: &[&str], name: &str) -> (soundcraft_ui_egui::SoundApp, std::path::PathBuf) {
    with_preset_body(tag, plugins, name, b"{\"params\": {}}")
}

/// As [`with_presets`], each preset file holding `body`.
fn with_preset_body(tag: &str, plugins: &[&str], name: &str, body: &[u8]) -> (soundcraft_ui_egui::SoundApp, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("sc-slot-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for p in plugins {
        let folder = dir.join(soundcraft_ui_egui::preset_folder_name(p));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{name}.json")), body).unwrap();
    }
    let mut a = app(true);
    a.preset_dir = Some(dir.clone());
    (a, dir)
}

#[test]
fn a_grid_preset_line_inserts_by_keyboard() {
    let p = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
    let (a, dir) = with_presets("grid-keys", &[p.id], "Zebra Vox");
    let mut h = harness(a);
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(4);
    h.event(Event::Text("zebra".into()));
    h.run_steps(3);
    h.get_by_role_and_label(Role::RadioButton, "Grid view").click();
    h.run_steps(3);
    // From the search, forward through the panel.
    h.get_by_label_contains("Search plugins and presets").click();
    h.run_steps(3);
    for _ in 0..30 {
        if h.query_by_label_contains("preset Zebra Vox").is_some_and(|n| n.is_focused()) {
            break;
        }
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
    }
    assert!(h.get_by_label_contains("preset Zebra Vox").is_focused(), "Tab reaches the preset line");
    crate::plugin_browser::press(&mut h, egui::Key::Enter);
    h.run_steps(3);
    let slot = h.state().engine.session().track(voice(&h)).unwrap().mixer.inserts[0].clone();
    let slot = slot.expect("Enter inserts the plugin");
    assert_eq!(slot.plugin, p.id, "Enter inserts the plugin");
    assert_eq!(slot.preset, "Zebra Vox", "with the preset applied: {}", h.state().plugin_slot.note);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Grid tiles drawn with a texture other than egui's own (fonts and plain fills use the default one).
fn pictures(h: &egui_kittest::Harness<'_, soundcraft_ui_egui::SoundApp>) -> usize {
    h.output().shapes.iter().filter(|s| matches!(&s.shape, egui::epaint::Shape::Rect(r) if r.fill_texture_id() != egui::TextureId::default())).count()
}

/// A plugin whose thumbnail was kept shows that picture on its grid tile; once cleared, its tile is the coloured one
/// again, without restarting the panel.
#[test]
fn a_kept_thumbnail_is_drawn_on_the_grid_tile_until_it_is_cleared() {
    let dir = std::env::temp_dir().join(format!("sc-slot-thumbnail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut a = app(true);
    a.engine.set_settings_dir(&dir);
    a.run("plugins.set_view", json!({"setting": "slot_view", "value": "grid"})).unwrap();
    let mut h = harness(a);
    let (plugin, name) = unique_effect();
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(4);
    h.event(Event::Text(name.clone()));
    h.run_steps(4);
    assert_eq!(h.state().plugin_slot.view, View::Grid);
    assert_eq!(pictures(&h), 0, "no thumbnail yet: the coloured tile");
    let grab = dir.join("grab.png");
    image::RgbaImage::from_pixel(400, 250, image::Rgba([30, 160, 90, 255])).save(&grab).unwrap();
    h.state_mut().run("plugins.set_thumbnail", json!({"plugin": plugin, "file": grab})).unwrap();
    h.run_steps(4);
    assert!(pictures(&h) > 0, "the kept picture is drawn on {name}'s tile");
    h.state_mut().run("plugins.clear_thumbnail", json!({"plugin": plugin})).unwrap();
    h.run_steps(4);
    assert_eq!(pictures(&h), 0, "cleared: the coloured tile again");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A stored thumbnail is read as hostile input: one larger than any thumbnail (swapped in on disk) isn't decoded or
/// drawn; the tile stays the coloured one.
#[test]
fn a_stored_picture_larger_than_a_thumbnail_is_not_drawn() {
    let dir = std::env::temp_dir().join(format!("sc-slot-big-thumbnail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (plugin, name) = unique_effect();
    let at = soundcraft_engine::plugin_thumbnails::path(&dir, &plugin);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    image::RgbaImage::from_pixel(2400, 1500, image::Rgba([200, 60, 30, 255])).save(&at).unwrap();
    let mut a = app(true);
    a.engine.set_settings_dir(&dir);
    a.run("plugins.set_view", json!({"setting": "slot_view", "value": "grid"})).unwrap();
    let mut h = harness(a);
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(4);
    h.event(Event::Text(name.clone()));
    h.run_steps(4);
    assert!(h.query_by_label_contains(&format!("{name}, ")).is_some(), "{name}'s tile is shown");
    assert_eq!(pictures(&h), 0, "the oversized picture isn't drawn");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Capturing needs a plugin window open: with no audio engine (so no editor), the command says why instead of keeping
/// an empty picture.
#[test]
fn capturing_without_an_open_plugin_window_is_refused_and_keeps_nothing() {
    let dir = std::env::temp_dir().join(format!("sc-slot-capture-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut a = app(true);
    a.engine.set_settings_dir(&dir);
    let (plugin, _) = unique_effect();
    a.run("mix.insert", json!({"plugin": plugin, "slot": 0})).unwrap();
    let err = a.run("ui.plugin_thumbnail", json!({"slot": 0})).unwrap_err();
    assert!(err.contains("window"), "{err}");
    assert!(a.run("ui.plugin_thumbnail", json!({"slot": 1})).unwrap_err().contains("no plugin"));
    assert!(!soundcraft_engine::plugin_thumbnails::path(&dir, &plugin).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A `track` that names no track (a fraction, a negative number, an unknown name) is refused, never taken as the
/// selected track's plugin.
#[test]
fn a_thumbnail_for_a_mistyped_track_is_refused_not_taken_from_the_selected_one() {
    let mut a = app(true);
    let (plugin, _) = unique_effect();
    a.run("mix.insert", json!({"plugin": plugin, "slot": 0})).unwrap();
    for track in [json!(1.5), json!(-1), json!("No such track"), json!(true)] {
        let err = a.run("ui.plugin_thumbnail", json!({"track": track, "slot": 0})).unwrap_err();
        assert!(err.contains("track") && !err.contains("window"), "{track}: {err}");
    }
}

#[test]
fn a_browser_handed_an_empty_slot_never_replaces_what_filled_it_meanwhile() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = harness(app(true));
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(4);
    h.get_by_role_and_label(Role::Button, "Full browser").click();
    h.run_steps(4);
    let (first, _) = unique_effect();
    // Filled from elsewhere (the quick menu, an agent) while the browser waits.
    h.state_mut().run("mix.insert", json!({"plugin": first, "slot": 0})).unwrap();
    h.run_steps(2);
    let other = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument && p.id != first).unwrap();
    h.event(Event::Text(other.name.into()));
    h.run_steps(3);
    crate::plugin_browser::press(&mut h, egui::Key::ArrowDown);
    crate::plugin_browser::press(&mut h, egui::Key::Enter);
    h.run_steps(3);
    let slot = h.state().engine.session().track(voice(&h)).unwrap().mixer.inserts[0].clone().unwrap();
    assert_eq!(slot.plugin, first, "the insert made meanwhile stays");
    assert!(h.state().plugin_browser.note.contains("no longer empty"), "{}", h.state().plugin_browser.note);
}

#[test]
fn a_new_session_forgets_both_pickers_slots() {
    let mut h = harness(app(true));
    let v = voice(&h);
    h.state_mut().plugin_browser.open_for(Target::Insert(v, 1));
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(3);
    h.state_mut().run("session.new", json!({"replace": true})).unwrap();
    h.run_steps(3);
    assert_eq!(h.state().plugin_browser.target, None, "the browser's slot was the old session's");
    assert_eq!(h.state().plugin_slot.slot, None, "and so was the panel's");
}

#[test]
fn a_preset_file_with_no_settings_is_not_reported_as_loaded() {
    let p = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
    let (a, dir) = with_preset_body("no-params", &[p.id], "Zebra Vox", b"{}");
    let mut h = harness(a);
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(4);
    h.event(Event::Text("zebra".into()));
    h.run_steps(3);
    h.get_by_role_and_label(Role::RadioButton, "Grid view").click();
    h.run_steps(3);
    h.get_by_label_contains("Search plugins and presets").click();
    h.run_steps(3);
    for _ in 0..30 {
        if h.query_by_label_contains("preset Zebra Vox").is_some_and(|n| n.is_focused()) {
            break;
        }
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
    }
    crate::plugin_browser::press(&mut h, egui::Key::Enter);
    h.run_steps(3);
    let note = h.state().plugin_slot.note.clone();
    assert!(note.contains("couldn't be loaded"), "the insert says the preset didn't load: {note}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_named_track_that_doesnt_exist_is_refused_not_swapped_for_the_selection() {
    let mut h = harness(app(true));
    let r = h.state_mut().run("ui.plugin_slot", json!({"track": "Nope", "slot": 0}));
    assert!(r.is_err(), "no track named Nope: {r:?}");
    assert!(!h.state().ui.show_plugin_slot, "and no panel opened on the selected track's slot");
}

#[test]
fn insert_turns_off_when_the_search_no_longer_lists_the_selection() {
    let mut h = harness(app(true));
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(4);
    let (_, name) = unique_effect();
    h.event(Event::Text(name.clone()));
    h.run_steps(3);
    crate::plugin_browser::press(&mut h, egui::Key::ArrowDown);
    assert!(!h.get_by_role_and_label(Role::Button, "Insert").accesskit_node().is_disabled(), "the match is selected");
    h.get_by_label_contains("Search plugins and presets").click();
    h.run_steps(2);
    h.event(Event::Text("zzzzqq".into()));
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Button, "Insert").accesskit_node().is_disabled(), "nothing listed, nothing to insert");
}

/// Only the items in view are laid out, in the list and in the grid; the rest is scrolled to.
#[test]
fn only_the_items_in_view_are_laid_out() {
    let total = soundcraft_dsp::plugins().iter().filter(|p| !p.is_instrument).count();
    let mut h = harness(app(true));
    h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
    h.run_steps(4);
    let listed = h.query_all_by_role(Role::ListBoxOption).count();
    assert!(listed > 0 && listed < total, "{listed} of {total} laid out in the list");
    h.get_by_role_and_label(Role::RadioButton, "Grid view").click();
    h.run_steps(3);
    let tiles = h.query_all_by_role(Role::ListBoxOption).count();
    assert!(tiles > 0 && tiles < total, "{tiles} of {total} laid out in the grid");
}
