//! The Mix window follows track folders: closing a folder takes its members' strips away, as in the
//! Edit window, and the band over a folder's strip opens and closes it from the keyboard.

use egui::accesskit::{Role, Toggled};
use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

/// Keys and Bass at the top level; Drums (Kick, Snare) inside Rhythm with Bass.
fn mix() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for name in ["Kick", "Snare", "Bass", "Keys"] {
        app.run("track.new", json!({"name": name})).unwrap();
    }
    app.run("track.move_to_new_folder", json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
    app.run("track.move_to_new_folder", json!({"tracks": ["Drums", "Bass"], "name": "Rhythm"})).unwrap();
    app.run("window.mix", json!({})).unwrap();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

/// The tracks with a strip in the Mix, read from their faders' names in the accessibility tree.
fn strips(h: &Harness<'_, SoundApp>) -> Vec<String> {
    h.get_all_by_role(Role::Slider).filter_map(|n| n.accesskit_node().label().and_then(|l| l.strip_suffix(" level").map(str::to_owned))).collect()
}

fn toggle(h: &mut Harness<'_, SoundApp>, folder: &str, open: bool) {
    h.state_mut().run("track.folder_toggle", json!({"track": folder, "open": open})).unwrap();
    h.run_steps(3);
}

#[test]
fn members_of_a_closed_folder_have_no_strip_even_through_a_nested_folder() {
    let mut h = mix();
    assert_eq!(strips(&h), ["Rhythm", "Drums", "Kick", "Snare", "Bass", "Keys"]);

    toggle(&mut h, "Drums", false);
    assert_eq!(strips(&h), ["Rhythm", "Drums", "Bass", "Keys"], "a closed folder keeps its own strip, its bus fader");

    toggle(&mut h, "Drums", true);
    toggle(&mut h, "Rhythm", false);
    assert_eq!(strips(&h), ["Rhythm", "Keys"], "closing the outer folder takes the inner folder and its members too");
}

#[test]
fn the_folder_band_opens_and_closes_its_folder_from_the_keyboard() {
    let mut h = mix();
    let open = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Button, "Drums folder").accesskit_node().toggled();
    assert_eq!(open(&h), Some(Toggled::True));

    h.get_by_role_and_label(Role::Button, "Drums folder").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(!h.state().engine.session().tracks.iter().any(|t| t.name == "Drums" && t.folder_open), "Enter closed the folder");
    assert_eq!(open(&h), Some(Toggled::False));
    assert!(!strips(&h).contains(&"Kick".to_owned()));
    assert!(h.get_by_role_and_label(Role::Button, "Drums folder").is_focused(), "focus stays on the band");

    h.key_press(Key::Space);
    h.run_steps(3);
    assert_eq!(open(&h), Some(Toggled::True), "Space opened it again");
    assert!(strips(&h).contains(&"Kick".to_owned()));
}
