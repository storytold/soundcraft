//! Finding strips in the Mix window by name, and spilling a folder, VCA or aux strip (#3099).

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

/// Kick and Snare in the folder Drums; Bass on the VCA Low; Snare and Keys send to Verb's bus; and a master.
fn mix() -> Harness<'static, SoundApp> {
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
    app.run("track.input", json!({"track": "Verb", "input": "Verb bus"})).unwrap();
    for name in ["Snare", "Keys"] {
        app.run("mix.send", json!({"track": name, "slot": 0, "bus": "Verb bus"})).unwrap();
    }
    app.run("window.mix", json!({})).unwrap();
    app.engine.session_mut().edit.selected_tracks.clear();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1500.0, 900.0)).build_ui_state(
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
    h.get_by_role_and_label(Role::TextInput, "Find strips").click();
    h.run_steps(3);
    h.event(Event::Text("KI, eys".into()));
    h.run_steps(3);
    assert_eq!(strips(&h), ["Keys", "Kick"]);
    assert!(h.query_by_label("2 of 8 strips").is_some(), "it says strips are left out");
    key(&mut h, Key::Escape);
    assert_eq!(strips(&h), ALL);
    assert!(h.query_by_label("2 of 8 strips").is_none());
    assert_eq!(h.state().engine.revision, before, "the session wasn't touched");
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
    run(&mut h, "session.new", json!({}));
    run(&mut h, "track.new", json!({"name": "Guitar"}));
    assert_eq!(strips(&h), ["Guitar"]);
}
