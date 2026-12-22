//! The automation of a track's sends in the track view menu of its header.

use egui::accesskit::{Role, Toggled};
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::{Route, SendSlot};
use soundcraft_ui_egui::{Services, SoundApp};

/// A mono and a stereo track that send to a stereo bus from slot B, a track without sends, and a Master Fader to which
/// a session file gave a send all the same.
fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("mix.new_bus", json!({"name": "Verb"})).unwrap();
    for (name, kind, format) in [("Mono", "audio", "mono"), ("Wide", "audio", "stereo"), ("Dry", "audio", "mono"), ("Sum", "master", "stereo")] {
        app.run("track.new", json!({"name": name, "kind": kind, "format": format})).unwrap();
        app.run("track.height", json!({"tracks": [name], "height": "medium"})).unwrap();
    }
    for track in ["Mono", "Wide"] {
        app.run("mix.send", json!({"track": track, "slot": "b", "bus": "Verb"})).unwrap();
    }
    let s = app.engine.session_mut();
    let bus = s.bus_by_name("Verb").unwrap().id;
    let sum = s.track_by_name("Sum").unwrap().id;
    s.track_mut(sum).unwrap().mixer.sends[1] = Some(SendSlot::new(Route::Bus(bus)));
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1400.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn open_view_menu(h: &mut Harness<SoundApp>, track: &str) {
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_role_and_label(Role::ComboBox, &format!("Track view for {track}")).click();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "volume").is_some(), "the view menu of {track} is open");
}

/// The lanes the view menu of `track` lists for send B, and whether each is the one shown.
fn lanes(h: &mut Harness<SoundApp>, track: &str) -> Vec<(&'static str, bool)> {
    open_view_menu(h, track);
    h.get_by_label_contains("Send B").click();
    h.run_steps(3);
    let column = h.get_by_role_and_label(Role::Button, "Level").rect().min.x;
    let named = |n: &egui_kittest::Node<'_>, name: &str| n.accesskit_node().label().as_deref() == Some(name) && n.rect().min.x == column;
    let shown = |name: &str| h.query_all_by_role(Role::Button).find(|n| named(n, name)).map(|n| n.accesskit_node().toggled() == Some(Toggled::True));
    ["Level", "Pan", "Mute"].into_iter().filter_map(|name| Some((name, shown(name)?))).collect()
}

#[test]
fn the_track_view_menu_shows_the_automation_of_a_send() {
    let mut h = harness();
    assert_eq!(lanes(&mut h, "Mono"), [("Level", false), ("Pan", false), ("Mute", false)]);
    h.get_by_role_and_label(Role::Button, "Level").click();
    h.run_steps(3);
    let view = |h: &Harness<SoundApp>, track: &str| h.state().engine.session().track_by_name(track).unwrap().view.clone();
    assert_eq!(view(&h, "Mono"), "send_b_level");
    assert_ne!(view(&h, "Wide"), "send_b_level", "only the track whose menu it is");
    assert_eq!(lanes(&mut h, "Mono"), [("Level", true), ("Pan", false), ("Mute", false)]);
}

#[test]
fn the_track_view_menu_offers_only_the_send_lanes_that_playback_follows() {
    let mut h = harness();
    assert_eq!(lanes(&mut h, "Wide"), [("Level", false), ("Mute", false)], "a stereo send has no pan");
    for track in ["Dry", "Sum"] {
        open_view_menu(&mut h, track);
        assert!(h.query_by_label_contains("Send ").is_none(), "{track} sends nothing");
    }
}
