//! Finding strips in the Mix window by name, and spilling a folder, VCA or aux strip (#3099).

use egui::accesskit::{Live, Role};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

/// Kick and Snare in the folder Drums; Bass on the VCA Low; Snare and Keys send to Verb's bus; and a master.
fn mix() -> Harness<'static, SoundApp> {
    mix_sized(1500.0)
}

fn mix_sized(width: f32) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for name in ["Kick", "Snare", "Bass", "Keys"] {
        app.run("track.new", json!({"name": name})).unwrap();
    }
    for (kind, name) in [("vca", "Low"), ("aux", "Verb"), ("master", "Main")] {
        app.run("track.new", json!({"kind": kind, "name": name})).unwrap();
    }
    app.run("track.move_to_new_folder", json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
    app.run("track.vca", json!({"tracks": ["Bass"], "vca": "Low"})).unwrap();
    app.run("mix.new_bus", json!({"name": "Verb bus"})).unwrap();
    app.run("track.input", json!({"track": "Verb", "input": "Verb bus", "create_bus": true})).unwrap();
    for name in ["Snare", "Keys"] {
        app.run("mix.send", json!({"track": name, "slot": 0, "bus": "Verb bus"})).unwrap();
    }
    app.run("window.mix", json!({})).unwrap();
    app.engine.session_mut().edit.selected_tracks.clear();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(width, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

/// The strips shown, by their faders' names, sorted.
fn strips(h: &Harness<'_, SoundApp>) -> Vec<String> {
    let mut names: Vec<String> = h
        .get_all_by_role(Role::Slider)
        .filter_map(|n| n.accesskit_node().label().and_then(|l| l.strip_suffix(" level").map(str::to_owned)))
        .collect();
    names.sort();
    names
}

/// How far down Kick's fader starts.
fn fader_top(h: &Harness<'_, SoundApp>) -> f32 {
    h.get_by_role_and_label(Role::Slider, "Kick level").rect().min.y
}

fn run(h: &mut Harness<'_, SoundApp>, id: &str, params: serde_json::Value) {
    h.state_mut().run(id, params).unwrap();
    h.run_steps(3);
}

fn key(h: &mut Harness<'_, SoundApp>, key: Key) {
    for pressed in [true, false] {
        h.event(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(3);
}

const ALL: [&str; 8] = ["Bass", "Drums", "Keys", "Kick", "Low", "Main", "Snare", "Verb"];

#[test]
fn typing_names_keeps_only_those_strips_and_escape_brings_back_the_rest() {
    let mut h = mix();
    assert_eq!(strips(&h), ALL);
    let before = h.state().engine.revision;
    let top = fader_top(&h);
    h.get_by_role_and_label(Role::Button, "Find strips").click();
    h.run_steps(4);
    h.event(Event::Text("KI, eys".into()));
    // An announcement lasts a quarter of a second: each step is checked.
    let said = (0..3).any(|_| {
        h.step();
        h.query_by_role_and_label(Role::Status, "2 of 8 strips").is_some_and(|n| n.accesskit_node().data().live() == Some(Live::Polite))
    });
    assert!(said, "a screen reader hears that strips are left out");
    assert_eq!(strips(&h), ["Keys", "Kick"]);
    assert_eq!(fader_top(&h), top, "the search takes no height from the strips");
    key(&mut h, Key::Escape);
    assert_eq!(strips(&h), ALL);
    assert!(h.query_by_role_and_label(Role::TextInput, "Find strips").is_none(), "the heading is back");
    assert_eq!(h.state().engine.revision, before, "the session wasn't touched");
    // The cross ends it too, and so does leaving the field empty.
    run(&mut h, "view.mix_find", json!({"text": "bass"}));
    h.get_by_role_and_label(Role::Button, "Stop finding strips").click();
    h.run_steps(3);
    assert_eq!(strips(&h), ALL);
    h.get_by_role_and_label(Role::Button, "Find strips").click();
    h.run_steps(4);
    h.get_by_role_and_label(Role::Button, "Keys track name").click();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::TextInput, "Find strips").is_none());
}

#[test]
fn a_spill_shows_what_goes_into_the_strip_and_the_master() {
    let mut h = mix();
    run(&mut h, "view.mix_spill", json!({"track": "Drums"}));
    assert_eq!(strips(&h), ["Drums", "Kick", "Main", "Snare"]);
    run(&mut h, "view.mix_spill", json!({"track": "Low"}));
    assert_eq!(strips(&h), ["Bass", "Low", "Main"]);
    run(&mut h, "view.mix_spill", json!({"track": "Verb"}));
    assert_eq!(strips(&h), ["Keys", "Main", "Snare", "Verb"]);
    // Find looks inside the spill.
    run(&mut h, "view.mix_find", json!({"text": "key"}));
    assert_eq!(strips(&h), ["Keys"]);
    run(&mut h, "view.mix_find", json!({"text": null}));
    h.get_by_role_and_label(Role::Button, "Feeding Verb, stop spilling").click();
    h.run_steps(3);
    assert_eq!(strips(&h), ALL);
    assert!(h.state_mut().run("view.mix_spill", json!({"track": "Keys"})).is_err(), "nothing goes into an audio track");
}

#[test]
fn the_name_menu_spills_and_stops() {
    let mut h = mix();
    let menu = |h: &mut Harness<'_, SoundApp>, track: &str| {
        h.get_by_role_and_label(Role::Button, &format!("{track} track name")).click_secondary();
        h.run_steps(3);
    };
    menu(&mut h, "Keys");
    assert!(h.query_by_label("Spill").is_none(), "an audio track has nothing to spill");
    key(&mut h, Key::Escape);
    menu(&mut h, "Drums");
    h.get_by_label("Spill").click();
    h.run_steps(3);
    assert_eq!(strips(&h), ["Drums", "Kick", "Main", "Snare"]);
    // Escape closes the menu first, then ends the spill.
    menu(&mut h, "Drums");
    assert!(h.query_by_label("Stop Spilling").is_some());
    key(&mut h, Key::Escape);
    assert_eq!(strips(&h), ["Drums", "Kick", "Main", "Snare"]);
    key(&mut h, Key::Escape);
    assert_eq!(strips(&h), ALL);
}

#[test]
fn closed_folders_are_looked_into_and_hidden_tracks_stay_hidden() {
    let mut h = mix();
    run(&mut h, "track.folder_toggle", json!({"track": "Drums", "open": false}));
    run(&mut h, "track.hide", json!({"tracks": ["Snare"]}));
    assert_eq!(strips(&h), ["Bass", "Drums", "Keys", "Low", "Main", "Verb"]);
    run(&mut h, "view.mix_spill", json!({"track": "Drums"}));
    assert_eq!(strips(&h), ["Drums", "Kick", "Main"]);
}

#[test]
fn a_deleted_spill_a_strip_asked_for_and_another_session_show_every_strip() {
    let mut h = mix();
    run(&mut h, "view.mix_spill", json!({"track": "Verb"}));
    run(&mut h, "view.scroll_into_view", json!({"track": "Bass"}));
    assert_eq!(strips(&h), ALL, "a strip asked for by name is shown");
    run(&mut h, "view.mix_spill", json!({"track": "Verb"}));
    run(&mut h, "track.delete", json!({"tracks": ["Verb"]}));
    assert_eq!(strips(&h), ["Bass", "Drums", "Keys", "Kick", "Low", "Main", "Snare"]);
    run(&mut h, "view.mix_find", json!({"text": "kick"}));
    run(&mut h, "session.new", json!({"replace": true}));
    run(&mut h, "track.new", json!({"name": "Guitar"}));
    assert_eq!(strips(&h), ["Guitar"]);
}

#[test]
fn shift_click_takes_only_the_strips_shown_between() {
    let mut h = mix();
    run(&mut h, "track.folder_toggle", json!({"track": "Drums", "open": false}));
    run(&mut h, "view.mix_find", json!({"text": "kick, keys"}));
    h.get_by_role_and_label(Role::Button, "Kick track name").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Keys track name").click_modifiers(Modifiers::SHIFT);
    h.run_steps(3);
    let s = h.state().engine.session();
    let mut selected: Vec<&str> = s.edit.selected_tracks.iter().map(|id| s.track(*id).unwrap().name.as_str()).collect();
    selected.sort_unstable();
    assert_eq!(selected, ["Keys", "Kick"], "not Snare or Bass, which lie between them");
}

/// With Bass and Kick selected and only Kick found, nothing on screen says that Bass is selected too.
#[test]
fn the_name_menu_leaves_selected_tracks_alone_that_are_not_shown() {
    let mut h = mix();
    let (bass, kick) = {
        let s = h.state().engine.session();
        (s.track_by_name("Bass").unwrap().id, s.track_by_name("Kick").unwrap().id)
    };
    h.state_mut().engine.session_mut().edit.selected_tracks = vec![bass, kick];
    let inactive = |h: &mut Harness<'_, SoundApp>| {
        h.get_by_role_and_label(Role::Button, "Kick track name").click_secondary();
        h.run_steps(3);
        h.get_by_label("Make Inactive").click();
        h.run_steps(3);
        let s = h.state().engine.session();
        [bass, kick].map(|id| s.track(id).unwrap().inactive)
    };
    run(&mut h, "view.mix_find", json!({"text": "kick"}));
    assert_eq!(inactive(&mut h), [false, true]);
    run(&mut h, "edit.undo", json!({}));

    run(&mut h, "view.mix_find", json!({"text": null}));
    assert_eq!(inactive(&mut h), [true, true], "with every strip shown the whole selection takes it");
}

/// Batch Rename from the name menu takes the same tracks as the rest of that menu.
#[test]
fn batch_rename_from_the_name_menu_leaves_out_selected_tracks_that_are_not_shown() {
    let mut h = mix();
    let ids = {
        let s = h.state().engine.session();
        ["Bass", "Kick", "Keys"].map(|name| s.track_by_name(name).unwrap().id)
    };
    let renamed = |h: &mut Harness<'_, SoundApp>| {
        h.state_mut().engine.session_mut().edit.selected_tracks = ids.to_vec();
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Kick track name").click_secondary();
        h.run_steps(3);
        h.get_by_label("Batch Rename Tracks…").click();
        h.run_steps(3);
        h.get_by_label("4. Numbering").click();
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Apply").click();
        h.run_steps(3);
        let s = h.state().engine.session();
        ids.map(|id| s.track(id).unwrap().name.clone())
    };
    run(&mut h, "view.mix_find", json!({"text": "k"}));
    assert!(!strips(&h).contains(&"Bass".to_owned()), "Find leaves Bass out");
    let [bass, kick, keys] = renamed(&mut h);
    assert_eq!(bass, "Bass", "a track that isn't shown keeps its name");
    assert!(kick != "Kick" && keys != "Keys", "both tracks shown are renamed: {kick}, {keys}");
    run(&mut h, "edit.undo", json!({}));

    run(&mut h, "view.mix_find", json!({"text": null}));
    let [bass, kick, keys] = renamed(&mut h);
    assert!(bass != "Bass" && kick != "Kick" && keys != "Keys", "with every strip shown the whole selection is renamed: {bass}, {kick}, {keys}");
}

#[test]
fn a_track_just_made_is_shown() {
    let mut h = mix();
    run(&mut h, "view.mix_find", json!({"text": "gui"}));
    run(&mut h, "track.new", json!({"name": "Guitar"}));
    assert_eq!(strips(&h), ["Guitar"], "it is one of those looked for");
    run(&mut h, "track.new", json!({"name": "Organ"}));
    assert_eq!(strips(&h).len(), ALL.len() + 2, "it isn't, so every strip is shown");
}

#[test]
fn the_first_track_of_an_empty_session_is_shown_though_a_search_is_on() {
    let mut h = mix();
    run(&mut h, "session.new", json!({"replace": true}));
    run(&mut h, "view.mix_find", json!({"text": "kick"}));
    run(&mut h, "track.new", json!({"name": "Guitar"}));
    assert_eq!(strips(&h), ["Guitar"]);
}

/// The TRACKS heading is what says strips are left out.
#[test]
fn putting_another_tab_over_the_tracks_panel_shows_every_strip() {
    let mut h = mix();
    run(&mut h, "ui.dock", json!({"operation": "open", "panel": "history"}));
    run(&mut h, "ui.dock", json!({"operation": "move", "panel": "history", "target": "tracks", "zone": "tab"}));
    run(&mut h, "view.mix_spill", json!({"track": "Drums"}));
    assert_eq!(strips(&h), ["Drums", "Kick", "Main", "Snare"], "the search brought the panel up");
    run(&mut h, "ui.dock", json!({"operation": "activate", "panel": "history"}));
    assert_eq!(strips(&h), ALL);
}

/// A plugin panel keeps Escape for itself while one of its lines has the keyboard, but not once another tab covers it.
#[test]
fn escape_ends_a_spill_with_a_plugin_panel_behind_the_tracks_panel() {
    let mut h = mix();
    for panel in ["pluginBrowser", "pluginSlot"] {
        run(&mut h, "ui.dock", json!({"operation": "open", "panel": panel}));
        run(&mut h, "ui.dock", json!({"operation": "move", "panel": panel, "target": "tracks", "zone": "tab"}));
        run(&mut h, "ui.dock", json!({"operation": "activate", "panel": panel}));
        key(&mut h, Key::ArrowDown);
        let line = h.ctx.memory(egui::Memory::focused);
        assert!(line.is_some() && !h.ctx.text_edit_focused(), "{panel}: a line has the keyboard");
        run(&mut h, "view.mix_spill", json!({"track": "Drums"}));
        assert_eq!(strips(&h), ["Drums", "Kick", "Main", "Snare"], "{panel}");
        h.get_by_role_and_label(Role::Slider, "Kick level").focus();
        h.run_steps(2);
        key(&mut h, Key::Escape);
        assert_eq!(strips(&h), ALL, "{panel}");
        run(&mut h, "ui.dock", json!({"operation": "close", "panel": panel}));
    }
}

/// Undo hands a removed track's id to the next one made.
#[test]
fn a_spill_ends_with_its_track_even_while_the_edit_window_shows() {
    let mut h = mix();
    run(&mut h, "track.new", json!({"kind": "aux", "name": "Delay"}));
    run(&mut h, "view.mix_spill", json!({"track": "Delay"}));
    assert_eq!(strips(&h), ["Delay", "Main"]);
    run(&mut h, "window.edit", json!({}));
    run(&mut h, "edit.undo", json!({}));
    run(&mut h, "track.new", json!({"kind": "aux", "name": "Echo"}));
    run(&mut h, "window.mix", json!({}));
    assert_eq!(strips(&h).len(), ALL.len() + 1);
}

#[test]
fn a_folder_spill_leaves_out_what_a_vca_inside_it_controls_elsewhere() {
    let mut h = mix();
    run(&mut h, "track.move_to_folder", json!({"tracks": ["Low"], "folder": "Drums"}));
    run(&mut h, "view.mix_spill", json!({"track": "Drums"}));
    assert_eq!(strips(&h), ["Drums", "Kick", "Low", "Main", "Snare"], "Bass is on Low, but not in Drums");
}

#[test]
fn a_long_name_keeps_both_ways_out_in_reach() {
    let mut h = mix_sized(520.0);
    run(&mut h, "track.rename", json!({"track": "Verb", "name": "A very long name for a reverb return"}));
    run(&mut h, "view.mix_spill", json!({"track": "A very long name for a reverb return"}));
    let spill = h.get_by_role_and_label(Role::Button, "Feeding A very long name for a reverb return, stop spilling").rect();
    let find = h.get_by_role_and_label(Role::Button, "Find strips").rect();
    assert!(spill.min.x >= 0.0 && spill.max.x < find.min.x, "{spill:?} {find:?}");
    // Finding inside the spill, both can still be ended.
    run(&mut h, "view.mix_find", json!({"text": "keys"}));
    let label = "A very long name for a reverb return, stop spilling";
    let (spill, field) = (h.get_by_role_and_label(Role::Button, label).rect(), h.get_by_role_and_label(Role::TextInput, "Find strips").rect());
    let end = h.get_by_role_and_label(Role::Button, "Stop finding strips").rect();
    assert!(spill.width() > 20.0 && spill.max.x < field.min.x && field.width() > 50.0 && field.max.x < end.min.x, "{spill:?} {field:?} {end:?}");
    h.get_by_role_and_label(Role::Button, label).click();
    h.run_steps(3);
    assert_eq!(strips(&h), ["Keys"]);
}

#[test]
fn a_field_filled_by_a_script_stays_while_it_is_emptied() {
    let mut h = mix();
    run(&mut h, "view.mix_find", json!({"text": "b"}));
    h.get_by_role_and_label(Role::TextInput, "Find strips").click();
    h.run_steps(3);
    key(&mut h, Key::End);
    key(&mut h, Key::Backspace);
    assert_eq!(strips(&h), ALL);
    h.event(Event::Text("keys".into()));
    h.run_steps(3);
    assert_eq!(strips(&h), ["Keys"]);
}

#[test]
fn narrowed_from_the_edit_window_the_mix_still_says_so_or_shows_every_strip() {
    let mut h = mix();
    run(&mut h, "window.edit", json!({}));
    h.state_mut().run("view.mix_find", json!({"text": "gui"})).unwrap();
    h.state_mut().run("track.new", json!({"name": "Organ"})).unwrap();
    run(&mut h, "window.mix", json!({}));
    assert_eq!(strips(&h).len(), ALL.len() + 1, "a track just made is shown, even before the search was drawn");
    run(&mut h, "window.edit", json!({}));
    run(&mut h, "view.mix_spill", json!({"track": "Drums"}));
    run(&mut h, "window.track_list", json!({}));
    run(&mut h, "window.mix", json!({}));
    assert_eq!(strips(&h).len(), ALL.len() + 1, "its panel was closed again");
    run(&mut h, "view.mix_find", json!({"text": ""}));
    assert!(!h.state().ui.show_tracks_list, "ending a search opens nothing");
}

#[test]
fn a_closed_tracks_panel_opens_for_a_search_and_closing_it_shows_every_strip() {
    let mut h = mix();
    h.state_mut().ui.show_tracks_list = false;
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "Find strips").is_none());
    run(&mut h, "view.mix_spill", json!({"track": "Drums"}));
    assert_eq!(strips(&h), ["Drums", "Kick", "Main", "Snare"]);
    assert!(h.query_by_role_and_label(Role::Button, "In Drums, stop spilling").is_some());
    run(&mut h, "window.track_list", json!({}));
    assert_eq!(strips(&h), ALL);
}

#[test]
fn asked_for_without_words_the_field_takes_the_keyboard() {
    let mut h = mix();
    run(&mut h, "window.edit", json!({}));
    run(&mut h, "view.mix_find", json!({}));
    h.event(Event::Text("bass".into()));
    h.run_steps(3);
    assert_eq!(strips(&h), ["Bass"]);
}

/// The panel then flies out over the strips, which counts as out of sight: the search opens its column.
#[test]
fn find_works_from_a_tracks_column_collapsed_to_icons() {
    use craft_behavior::dock::{Action, Permissions};
    let mut h = mix();
    let collapse = Action::set_iconic(soundcraft_ui_egui::docking::Panel::Tracks, true);
    h.state_mut().ui.mix_docking.apply(collapse, false, |_| Permissions::default()).unwrap();
    h.run_steps(4);
    h.get_by_role_and_label(Role::Button, "Tracks and Groups").click();
    h.run_steps(8);
    h.get_by_role_and_label(Role::Button, "Find strips").click();
    h.run_steps(4);
    h.event(Event::Text("kick".into()));
    h.run_steps(4);
    assert_eq!(strips(&h), ["Kick"]);
    key(&mut h, Key::Escape);
    assert_eq!(strips(&h), ALL);
}
