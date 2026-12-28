//! Dragging a plugin from the Plugin Browser onto an insert slot, an instrument slot or a track, and the insert and
//! instrument menus honouring favorite and hidden marks.
use egui::accesskit::Role;
use egui::{Event, PointerButton, Pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness(engine: soundcraft_engine::Engine, window: MainWindow) -> Harness<'static, SoundApp> {
    harness_sized(engine, window, vec2(1600.0, 1400.0))
}

fn harness_sized(engine: soundcraft_engine::Engine, window: MainWindow, size: egui::Vec2) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.window = window;
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(size).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

fn engine_with(tracks: &[(&str, &str)]) -> soundcraft_engine::Engine {
    let mut e = soundcraft_engine::Engine::default();
    for (name, kind) in tracks {
        e.execute("track.new", &json!({"name": name, "kind": kind})).unwrap();
    }
    e
}

/// The centre of the widget whose accessible name starts with `label`. Not just holds it: on macOS
/// the browser also lists the system's Audio Units, and "AUSampler, Apple" holds "Sampler, ".
fn centre(h: &Harness<'_, SoundApp>, label: &str) -> Pos2 {
    centre_where(h, label, |l| l.starts_with(label))
}

/// The centre of the widget whose accessible name passes `pick` (`what` names it in a failure).
fn centre_where(h: &Harness<'_, SoundApp>, what: &str, pick: impl Fn(&str) -> bool) -> Pos2 {
    let node = h.get_by(|n| n.label().is_some_and(|l| pick(&l)));
    let b = node.accesskit_node().bounding_box().unwrap_or_else(|| panic!("{what} has no bounds"));
    egui::pos2(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32)
}

/// Press on `from`, move in steps to `to`, release there.
fn drag(h: &mut Harness<'_, SoundApp>, from: Pos2, to: Pos2) {
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.run_steps(1);
    for k in 1..=8 {
        let t = k as f32 / 8.0;
        h.event(Event::PointerMoved(from + (to - from) * t));
        h.run_steps(1);
    }
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(3);
}

/// Opens the Plugin Browser and types `name` into its search, so the plugin's line is in view.
fn browse(h: &mut Harness<'_, SoundApp>, name: &str) {
    h.state_mut().run("window.plugin_browser", json!({})).unwrap();
    h.state_mut().plugin_browser.side = soundcraft_ui_egui::plugin_browser::Side::All;
    h.run_steps(3);
    h.event(Event::Text(name.to_string()));
    h.run_steps(3);
}

/// The browser's list, as the screen shows it: from its search field down to the bottom of its last line.
fn browser_list(h: &Harness<'_, SoundApp>) -> egui::Rect {
    let b = h.get_by_role_and_label(Role::TextInput, "Search plugins and presets").accesskit_node().bounding_box().unwrap();
    let lines = h.get_all_by_role(Role::ListBoxOption).filter_map(|n| n.accesskit_node().bounding_box()).fold(b.y1, |y, r| y.max(r.y1));
    egui::Rect::from_min_max(egui::pos2(b.x0 as f32, b.y0 as f32), egui::pos2(b.x1 as f32, lines as f32))
}

fn built_in(instrument: bool) -> &'static soundcraft_dsp::PluginInfo {
    soundcraft_dsp::plugins().iter().copied().find(|p| p.is_instrument == instrument).unwrap()
}

#[test]
fn a_plugin_dropped_on_insert_c_goes_into_insert_c() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = harness(engine_with(&[("Voice", "audio")]), MainWindow::Mix);
    let p = built_in(false);
    browse(&mut h, p.name);
    let (from, to) = (centre(&h, &format!("{}, ", p.name)), centre(&h, "Insert C for Voice"));
    drag(&mut h, from, to);
    let inserts = h.state().engine.session().tracks[0].mixer.inserts.clone();
    assert_eq!(inserts.get(2).cloned().flatten().map(|i| i.plugin), Some(p.id.to_string()), "slot C has it: {inserts:?}");
    assert!(inserts.iter().enumerate().all(|(k, i)| k == 2 || i.is_none()), "and no other slot");
    let note = h.state().plugin_browser.note.clone();
    assert!(note.contains(p.name) && note.contains("Voice"), "the result is announced: {note}");
}

#[test]
fn a_plugin_dropped_on_a_filled_slot_says_which_plugin_it_replaced() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = harness(engine_with(&[("Voice", "audio")]), MainWindow::Mix);
    let effects: Vec<_> = soundcraft_dsp::plugins().iter().copied().filter(|p| !p.is_instrument).collect();
    let (old, new) = (effects[0], effects[1]);
    h.state_mut().engine.execute("mix.insert", &json!({"track": 1, "slot": 2, "plugin": old.id})).unwrap();
    h.run_steps(2);
    browse(&mut h, new.name);
    let from = centre(&h, &format!("{}, ", new.name));
    let b = h.get_by_label("Insert C for Voice").accesskit_node().bounding_box().unwrap();
    let to = egui::pos2(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32);
    drag(&mut h, from, to);
    let inserts = h.state().engine.session().tracks[0].mixer.inserts.clone();
    assert_eq!(inserts.get(2).cloned().flatten().map(|i| i.plugin), Some(new.id.to_string()), "{inserts:?}");
    let note = h.state().plugin_browser.note.clone();
    assert!(note.contains(new.name) && note.contains(old.name), "the replaced plugin is named: {note}");
}

#[test]
fn a_plugin_given_to_the_slot_that_holds_it_keeps_its_settings() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let p = built_in(false);
    let param = p.params.first().expect("a built-in effect with a parameter");
    let value = if param.default == param.max { param.min } else { param.max };
    for dropped in [true, false] {
        let mut h = harness(engine_with(&[("Voice", "audio")]), MainWindow::Mix);
        let track = h.state().engine.session().tracks[0].id;
        h.state_mut().run("mix.insert", json!({"track": track.0, "slot": 2, "plugin": p.id, "params": {param.id: value}})).unwrap();
        browse(&mut h, p.name);
        if dropped {
            let (from, to) = (centre(&h, &format!("{}, ", p.name)), centre(&h, "Insert C for Voice"));
            drag(&mut h, from, to);
        } else {
            h.state_mut().plugin_browser.open_for(soundcraft_ui_egui::plugin_browser::Target::Insert(track, 2));
            h.run_steps(3);
            for key in [egui::Key::ArrowDown, egui::Key::Enter] {
                h.key_press(key);
                h.run_steps(3);
            }
        }
        let note = h.state().plugin_browser.note.clone();
        let held = h.state().engine.session().tracks[0].mixer.inserts[2].clone().unwrap();
        assert_eq!(held.params.get(param.id).copied(), Some(value), "dropped: {dropped} ({note})");
        assert!(note.contains("already in insert C on Voice"), "dropped: {dropped}: {note}");
    }
}

#[test]
fn an_instrument_given_again_to_its_track_keeps_its_settings() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let p = built_in(true);
    let param = p.params.first().expect("a built-in instrument with a parameter");
    let value = if param.default == param.max { param.min } else { param.max };
    for way in ["drop on its slot", "browser opened for its slot", "browser, track selected", "slot menu"] {
        let mut h = harness(engine_with(&[("Keys", "instrument")]), MainWindow::Mix);
        let track = h.state().engine.session().tracks[0].id;
        h.state_mut().run("view.mix_section", json!({"section": "instruments"})).unwrap();
        h.state_mut().run("mix.instrument", json!({"track": track.0, "plugin": p.id, "params": {param.id: value}})).unwrap();
        h.state_mut().run("edit.select", json!({"tracks": [track.0]})).unwrap();
        h.run_steps(3);
        // (named by its plugin first)
        let slot = centre_where(&h, "Instrument for Keys", |l| l.ends_with("Instrument for Keys"));
        let revision = h.state().engine.revision;
        if way == "slot menu" {
            h.get_by_label_contains("Instrument for Keys").click_secondary();
            h.run_steps(3);
            h.event(Event::Text(p.name.to_string()));
            h.run_steps(3);
            h.key_press(egui::Key::Enter);
            h.run_steps(3);
        } else {
            browse(&mut h, p.name);
            if way == "drop on its slot" {
                let from = centre(&h, &format!("{}, ", p.name));
                drag(&mut h, from, slot);
            } else {
                if way == "browser opened for its slot" {
                    h.state_mut().plugin_browser.open_for(soundcraft_ui_egui::plugin_browser::Target::Instrument(track));
                    h.run_steps(3);
                }
                for key in [egui::Key::ArrowDown, egui::Key::Enter] {
                    h.key_press(key);
                    h.run_steps(3);
                }
            }
        }
        let status = h.state().ui.status.clone();
        let held = h.state().engine.session().tracks[0].instrument.clone().unwrap();
        assert_eq!((held.plugin.as_str(), held.params.get(param.id).copied()), (p.id, Some(value)), "{way} ({status})");
        assert!(status.contains("already the instrument on Keys"), "{way}: {status}");
        assert_eq!(h.state().engine.revision, revision, "{way}: the document is untouched");
    }
}

#[test]
fn a_plugin_dropped_on_a_midi_track_is_refused_not_announced_as_inserted() {
    let _hosts = crate::plugin_manager::stable_hosts();
    // Notes comes last, so its header is below the floating Plugin Browser.
    let mut tracks: Vec<(&str, &str)> = ["Voice", "Bass", "Keys", "Pad", "Lead", "Choir"].map(|n| (n, "audio")).to_vec();
    tracks.push(("Notes", "midi"));
    let mut h = harness(engine_with(&tracks), MainWindow::Edit);
    let p = built_in(false);
    browse(&mut h, p.name);
    let (from, to) = (centre(&h, &format!("{}, ", p.name)), centre(&h, "Mute for Notes"));
    drag(&mut h, from, to);
    let notes = h.state().engine.session().tracks.iter().find(|t| t.name == "Notes").unwrap().mixer.inserts.clone();
    let note = h.state().plugin_browser.note.clone();
    assert!(notes.iter().all(Option::is_none), "nothing stored on the track: {notes:?} ({note})");
    assert!(note.contains("not inserted"), "{note}");
}

#[test]
fn an_instrument_dropped_on_an_insert_says_where_it_goes_instead_of_failing_quietly() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = harness(engine_with(&[("Voice", "audio")]), MainWindow::Mix);
    let p = built_in(true);
    browse(&mut h, p.name);
    let (from, to) = (centre(&h, &format!("{}, ", p.name)), centre(&h, "Insert A for Voice"));
    drag(&mut h, from, to);
    assert!(h.state().engine.session().tracks[0].mixer.inserts.iter().all(Option::is_none), "nothing inserted");
    let note = h.state().plugin_browser.note.clone();
    assert!(note.contains(p.name) && note.contains("instrument"), "{note}");
}

#[test]
fn an_instrument_dropped_on_an_instrument_slot_becomes_the_instrument() {
    let mut h = harness(engine_with(&[("Keys", "instrument")]), MainWindow::Mix);
    h.state_mut().run("view.mix_section", json!({"section": "instruments"})).unwrap();
    h.run_steps(2);
    let p = soundcraft_dsp::plugins().iter().copied().rfind(|p| p.is_instrument).unwrap();
    browse(&mut h, p.name);
    // A filled instrument slot is named by its plugin first: "<plugin>, Instrument for Keys".
    let slot = "Instrument for Keys";
    let (from, to) = (centre(&h, &format!("{}, ", p.name)), centre_where(&h, slot, |l| l.ends_with(slot)));
    drag(&mut h, from, to);
    let instrument = h.state().engine.session().tracks[0].instrument.clone().map(|i| i.plugin);
    assert_eq!(instrument, Some(p.id.to_string()));
}

#[test]
fn a_plugin_dropped_on_a_track_goes_into_its_first_free_insert() {
    // Drums comes last, so its header is below the floating Plugin Browser.
    let mut tracks: Vec<(&str, &str)> = ["Voice", "Bass", "Keys", "Pad", "Lead", "Choir"].map(|n| (n, "audio")).to_vec();
    tracks.push(("Drums", "audio"));
    let mut h = harness(engine_with(&tracks), MainWindow::Edit);
    let p = built_in(false);
    h.state_mut().engine.execute("mix.insert", &json!({"track": 7, "slot": 0, "plugin": p.id})).unwrap();
    browse(&mut h, p.name);
    let row = centre(&h, &format!("{}, ", p.name));
    // Anywhere on the track's header, even over one of its buttons: here, its mute button.
    let to = centre(&h, "Mute for Drums");
    let panel = browser_list(&h);
    assert!(!panel.expand(40.0).contains(to), "the target is clear of the browser's list: {to:?} {panel:?}");
    assert!(to.y < 1300.0, "and on screen, not scrolled under the window's bottom edge: {to:?}");
    drag(&mut h, row, to);
    let drums = h.state().engine.session().tracks.iter().find(|t| t.name == "Drums").unwrap().mixer.inserts.clone();
    let note = h.state().plugin_browser.note.clone();
    assert_eq!(drums.get(1).cloned().flatten().map(|i| i.plugin), Some(p.id.to_string()), "the first free insert: {drums:?} ({note})");
}

#[test]
fn a_click_on_a_row_still_highlights_it_rather_than_starting_a_drag() {
    let mut h = harness(engine_with(&[("Voice", "audio")]), MainWindow::Mix);
    let p = built_in(false);
    browse(&mut h, p.name);
    h.get_by_label_contains(&format!("{}, ", p.name)).click();
    h.run_steps(3);
    assert_eq!(h.state().plugin_browser.selected.as_deref(), Some(p.id));
    assert!(h.state().engine.session().tracks[0].mixer.inserts.iter().all(Option::is_none));
}

/// The labels of the insert menu's top level, for the first track.
fn insert_menu(h: &mut Harness<'_, SoundApp>) -> Vec<String> {
    // A right-click: a click on an empty slot opens the slot panel.
    h.get_by_label("Insert A for Voice").click_secondary();
    h.run_steps(3);
    h.get_all_by_role(Role::Button).filter_map(|n| n.accesskit_node().label()).collect()
}

#[test]
fn the_insert_menu_lists_favorites_first_and_leaves_hidden_plugins_out() {
    let mut e = engine_with(&[("Voice", "audio")]);
    let effects: Vec<&soundcraft_dsp::PluginInfo> = soundcraft_dsp::plugins().iter().copied().filter(|p| !p.is_instrument).collect();
    let (fav, hid) = (effects[effects.len() - 1], effects[0]);
    e.execute("plugins.set_favorite", &json!({"plugin": fav.id, "value": true})).unwrap();
    e.execute("plugins.set_hidden", &json!({"plugin": hid.id, "value": true})).unwrap();
    let mut h = harness(e, MainWindow::Mix);
    let top = insert_menu(&mut h);
    let at = |label: &str| top.iter().position(|l| l == label);
    let (favorite, first_category) = (at(fav.name), at("Eq").or(at("Dynamics")));
    assert!(favorite.is_some() && favorite < first_category, "the favorite leads the menu, before the categories: {top:?}");
    // Its category's submenu holds every other effect of that category, not the hidden one.
    let category = format!("{:?}", hid.category);
    h.get_by_label(&category).click();
    h.run_steps(3);
    let names: Vec<String> = h.get_all_by_role(Role::Button).filter_map(|n| n.accesskit_node().label()).collect();
    assert!(!names.iter().any(|l| l == hid.name), "{} is hidden from {category}: {names:?}", hid.name);
}

/// With more favorites than the screen holds, the favorites scroll in their own part of the menu: the categories
/// under them stay on screen to point at.
#[test]
fn with_many_favorites_the_insert_menu_still_reaches_its_categories() {
    let mut e = engine_with(&[("Voice", "audio")]);
    let effects: Vec<&soundcraft_dsp::PluginInfo> = soundcraft_dsp::plugins().iter().copied().filter(|p| !p.is_instrument).collect();
    for p in &effects {
        e.execute("plugins.set_favorite", &json!({"plugin": p.id, "value": true})).unwrap();
    }
    let height = 600.0;
    let mut h = harness_sized(e, MainWindow::Mix, vec2(1600.0, height));
    let top = insert_menu(&mut h);
    let category = format!("{:?}", effects[0].category);
    assert!(top.contains(&category), "the category is in the menu: {top:?}");
    let b = h.get_by_label(&category).accesskit_node().bounding_box().unwrap();
    assert!(b.y1 <= f64::from(height), "{category} is on screen below {} favorites: {b:?}", effects.len());
    let before = h.query_all_by_label(effects[0].name).count();
    h.get_by_label(&category).click();
    h.run_steps(3);
    assert!(h.query_all_by_label(effects[0].name).count() > before, "and opens its submenu, which lists {}", effects[0].name);
}

#[test]
fn the_menu_search_still_finds_a_hidden_plugin_and_says_it_is_hidden() {
    let mut e = engine_with(&[("Voice", "audio")]);
    let hid = soundcraft_dsp::plugins().iter().copied().find(|p| !p.is_instrument).unwrap();
    e.execute("plugins.set_hidden", &json!({"plugin": hid.id, "value": true})).unwrap();
    let mut h = harness(e, MainWindow::Mix);
    insert_menu(&mut h);
    h.event(Event::Text(hid.name.to_lowercase()));
    h.run_steps(3);
    let found = h.get_by_label_contains(hid.name).accesskit_node().label().unwrap_or_default();
    assert!(found.contains("hidden"), "listed and marked: {found}");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let first = h.state().engine.session().tracks[0].mixer.inserts[0].clone().map(|i| i.plugin);
    assert_eq!(first, Some(hid.id.to_string()), "and can still be inserted");
}

#[test]
fn a_favorite_leads_the_menu_search_results() {
    let mut e = engine_with(&[("Voice", "audio")]);
    let mut reverbs: Vec<_> =
        soundcraft_dsp::plugins().iter().copied().filter(|p| !p.is_instrument && p.name.to_lowercase().contains("reverb")).collect();
    reverbs.sort_by_key(|p| p.name.to_lowercase());
    assert!(reverbs.len() >= 2, "the test needs two built-in reverbs");
    let last = reverbs[reverbs.len() - 1];
    e.execute("plugins.set_favorite", &json!({"plugin": last.id, "value": true})).unwrap();
    let mut h = harness(e, MainWindow::Mix);
    insert_menu(&mut h);
    h.event(Event::Text("reverb".into()));
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let first = h.state().engine.session().tracks[0].mixer.inserts[0].clone().map(|i| i.plugin);
    assert_eq!(first, Some(last.id.to_string()), "Enter picks the first match, which is the favorite");
}

#[test]
fn a_plugin_dropped_on_a_mix_strip_name_goes_into_its_first_free_insert() {
    let mut h = harness(engine_with(&[("Voice", "audio")]), MainWindow::Mix);
    let p = built_in(false);
    h.state_mut().engine.execute("mix.insert", &json!({"track": 1, "slot": 0, "plugin": p.id})).unwrap();
    browse(&mut h, p.name);
    let from = centre(&h, &format!("{}, ", p.name));
    // The name sits in the strip's foot, below the fader and just above the window's bottom edge.
    let fader = h.get_by_role_and_label(Role::Slider, "Voice level").accesskit_node().bounding_box().unwrap();
    let to = egui::pos2(((fader.x0 + fader.x1) / 2.0) as f32 + 18.0, 1400.0 - 38.0);
    assert!(f64::from(to.y) > fader.y1, "below the fader");
    drag(&mut h, from, to);
    let inserts = h.state().engine.session().tracks[0].mixer.inserts.clone();
    let note = h.state().plugin_browser.note.clone();
    assert_eq!(inserts.get(1).cloned().flatten().map(|i| i.plugin), Some(p.id.to_string()), "the first free insert: {inserts:?} ({note})");
}

/// A CLAP plugin hidden in an earlier run, and found by a scan only after the menu opened, stays out of the menu.
#[test]
fn a_hidden_plugin_found_by_a_scan_after_the_menu_opened_stays_hidden() {
    let dir = std::env::temp_dir().join(format!("sc-plugin-drag-hidden-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugins.json"), br#"{"hidden": ["clap:org.soundcraft.test.gain"]}"#).unwrap();
    let mut e = engine_with(&[("Voice", "audio")]);
    e.set_settings_dir(&dir);
    let mut h = harness(e, MainWindow::Mix);
    h.get_by_label("Insert A for Voice").click_secondary();
    h.run_steps(3);
    // The installer builds and registers the fixture only once per process, so another test may have done it already.
    // Add the folder again now, with the menu open, so a scan publishes whatever the order of the tests.
    crate::track_preset_state::install_clap_fixture();
    {
        let _hosts = crate::plugin_manager::scanning_hosts();
        let before = soundcraft_clap_host::published_version();
        assert!(soundcraft_clap_host::add_search_dir(crate::common::fixture_dir()) > 0, "the fixture's plugins are found");
        assert_ne!(soundcraft_clap_host::published_version(), before, "the scan after the menu opened published its list");
    }
    h.get_by_label("CLAP").click();
    h.run_steps(3);
    h.get_by_label("SoundCraft tests").click();
    h.run_steps(3);
    let names: Vec<String> = h.get_all_by_role(Role::Button).filter_map(|n| n.accesskit_node().label()).collect();
    assert!(names.iter().any(|l| l == "Fixture Synth" || l.starts_with("Fixture Wide")), "the scan's plugins are listed: {names:?}");
    assert!(!names.iter().any(|l| l.starts_with("Fixture Gain")), "but not the hidden one: {names:?}");
    // The same open picker's search finds it, from the scan, and says it is hidden.
    h.get_by_role(Role::TextInput).click();
    h.run_steps(3);
    h.event(Event::Text("fixture gain".into()));
    h.run_steps(3);
    // Another test may have installed the VST3 fixture, whose "Fixture Gain" isn't hidden.
    let found: Vec<String> = h.get_all_by_label_contains("Fixture Gain").filter_map(|n| n.accesskit_node().label()).collect();
    assert!(found.iter().any(|l| l.contains("(CLAP)") && l.contains("hidden")), "the CLAP build is found and marked: {found:?}");
}

/// The highlighted search match stays highlighted when a mark set meanwhile (here by an agent) moves it up the list:
/// Enter picks the plugin that was highlighted, not whichever took its place.
#[test]
fn the_search_highlight_stays_on_its_plugin_when_the_matches_reorder() {
    let mut reverbs: Vec<_> =
        soundcraft_dsp::plugins().iter().copied().filter(|p| !p.is_instrument && p.name.to_lowercase().contains("reverb")).collect();
    reverbs.sort_by_key(|p| p.name.to_lowercase());
    assert!(reverbs.len() >= 2, "the test needs two built-in reverbs");
    let mut h = harness(engine_with(&[("Voice", "audio")]), MainWindow::Mix);
    insert_menu(&mut h);
    h.event(Event::Text("reverb".into()));
    h.run_steps(3);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    h.state_mut().engine.execute("plugins.set_favorite", &json!({"plugin": reverbs[1].id, "value": true})).unwrap();
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let first = h.state().engine.session().tracks[0].mixer.inserts[0].clone().map(|i| i.plugin);
    assert_eq!(first, Some(reverbs[1].id.to_string()), "the highlighted plugin, now first in the list");
}

/// A favorite whose format is switched off isn't offered in the quick menu, nor is that format's submenu; switched on
/// again, the favorite is back with its mark.
#[test]
fn a_format_switched_off_leaves_the_quick_menu_until_switched_on() {
    crate::track_preset_state::install_clap_fixture();
    let gain = "clap:org.soundcraft.test.gain";
    let mut e = engine_with(&[("Voice", "audio")]);
    e.execute("plugins.set_favorite", &json!({"plugin": gain, "value": true})).unwrap();
    e.execute("plugins.set_format", &json!({"format": "clap", "on": false})).unwrap();
    let mut h = harness(e, MainWindow::Mix);
    let names = insert_menu(&mut h);
    assert!(!names.iter().any(|l| l.starts_with("Fixture Gain")), "a switched-off format's favorite isn't offered: {names:?}");
    assert!(h.query_by_label("CLAP").is_none(), "nor its submenu");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.state_mut().engine.execute("plugins.set_format", &json!({"format": "clap", "on": true})).unwrap();
    let names = insert_menu(&mut h);
    assert!(
        names.iter().any(|l| l.starts_with("Fixture Gain") && l.contains("(CLAP)")),
        "switched on again, the favorite is back, with its format: {names:?}"
    );
}

/// The keyboard opens a slot's quick menu: Shift+F10 on the focused slot, as a right-click does.
#[test]
fn shift_f10_on_a_focused_slot_opens_its_quick_menu() {
    let mut h = harness(engine_with(&[("Voice", "audio")]), MainWindow::Mix);
    h.get_by_label("Insert A for Voice").focus();
    h.run_steps(2);
    assert!(h.query_by_label("CLAP").is_none(), "closed until asked");
    h.event(Event::Key { key: egui::Key::F10, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::SHIFT });
    h.run_steps(3);
    assert!(h.query_by_label("CLAP").is_some(), "the quick menu is open");
    assert!(!h.state().ui.show_plugin_slot, "and the Slot panel isn't");
}

/// From the panel docked at the right (Clips, Insert a plug-in), in the list and in the tiles, onto a track's lane in the
/// Edit window; the track needn't be selected.
#[test]
fn a_plugin_dragged_from_the_docked_panel_onto_a_lane_goes_on_that_track() {
    let _hosts = crate::plugin_manager::stable_hosts();
    for view in [soundcraft_ui_egui::plugin_slot::View::List, soundcraft_ui_egui::plugin_slot::View::Grid] {
        let mut h = harness(engine_with(&[("Voice", "audio"), ("Guitar", "audio")]), MainWindow::Edit);
        h.state_mut().run("edit.select", json!({"tracks": ["Voice"]})).unwrap();
        h.state_mut().run("ui.plugin_slot", json!({"slot": 0})).unwrap();
        h.state_mut().plugin_slot.slot = None;
        h.state_mut().plugin_slot.view = view;
        let p = built_in(false);
        h.state_mut().plugin_slot.search = p.name.to_string();
        h.run_steps(4);
        let from = centre(&h, &format!("{}, ", p.name));
        // In the lane, well to the right of the header and left of the panel.
        let head = h.get_all_by_label("Solo for Guitar").next().unwrap().rect();
        let to = egui::pos2(head.max.x + 300.0, head.center().y);
        assert!(to.x < from.x - 100.0);
        drag(&mut h, from, to);
        let s = h.state().engine.session();
        let insert = |name: &str| s.track_by_name(name).unwrap().mixer.inserts[0].as_ref().map(|i| i.plugin.clone());
        assert_eq!((insert("Voice"), insert("Guitar")), (None, Some(p.id.to_string())), "{view:?}: {}", h.state().ui.status);
        assert!(h.state().ui.status.contains("Guitar"), "{}", h.state().ui.status);
    }
}
