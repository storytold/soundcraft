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
    mix_sized(900.0)
}

fn mix_sized(height: f32) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for name in ["Kick", "Snare", "Bass", "Keys"] {
        app.run("track.new", json!({"name": name})).unwrap();
    }
    app.run("track.move_to_new_folder", json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
    app.run("track.move_to_new_folder", json!({"tracks": ["Drums", "Bass"], "name": "Rhythm"})).unwrap();
    app.run("window.mix", json!({})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, height)).build_ui_state(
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

/// Puts `track` just before `before` in the track order and leaves membership as it is: a folder
/// split from its members, which `track.move` no longer makes but a document edited outside the
/// engine can hold.
fn move_before(h: &mut Harness<'_, SoundApp>, track: &str, before: &str) {
    let tracks = &mut h.state_mut().engine.session_mut().tracks;
    let moved = tracks.remove(tracks.iter().position(|t| t.name == track).unwrap());
    tracks.insert(tracks.iter().position(|t| t.name == before).unwrap(), moved);
    h.run_steps(3);
}

/// The centre of a strip's fader, which sits inside that strip's column.
fn fader_x(h: &Harness<'_, SoundApp>, track: &str) -> f32 {
    h.get_by_role_and_label(Role::Slider, &format!("{track} level")).rect().center().x
}

#[test]
fn a_folder_moved_after_its_members_keeps_its_toggle_over_its_own_strip() {
    let mut h = mix();
    move_before(&mut h, "Drums", "Bass");
    assert_eq!(strips(&h), ["Rhythm", "Kick", "Snare", "Drums", "Bass", "Keys"], "Drums now follows its members");

    let toggle = h.get_by_role_and_label(Role::Button, "Drums folder").rect();
    assert!(toggle.x_range().contains(fader_x(&h, "Drums")), "the toggle is over the folder's strip");
    assert!(!toggle.x_range().contains(fader_x(&h, "Kick")), "not over the first member's");
}

#[test]
fn a_track_between_a_folders_members_splits_its_band_into_two_named_bands() {
    let mut h = mix();
    move_before(&mut h, "Keys", "Snare");
    assert_eq!(strips(&h), ["Rhythm", "Drums", "Kick", "Keys", "Snare", "Bass"]);

    for name in ["Drums folder: Kick", "Drums folder: Snare", "Rhythm folder: Drums, Kick", "Rhythm folder: Snare, Bass"] {
        assert!(h.query_by_role_and_label(Role::Group, name).is_some(), "no band named {name:?}");
    }
}

/// Folder bands make the strips taller; in a window too short for them, the Mix scrolls down to
/// their bottom rows instead of cutting them off.
#[test]
fn a_mix_window_shorter_than_its_strips_scrolls_down_to_them() {
    let mut h = mix_sized(520.0);
    let fader = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Slider, "Keys level").rect();
    let before = fader(&h);
    h.event(egui::Event::PointerMoved(egui::pos2(before.center().x, 250.0)));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -400.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(30);
    assert!(fader(&h).center().y < before.center().y - 10.0, "the strips did not scroll up: {before:?} then {:?}", fader(&h));
}

/// Folder bands take height from the strips. At any window height every fader still ends above its volume
/// readout, whatever the sections above it need, scrolling if the window is short.
#[test]
fn folder_bands_never_push_a_fader_into_its_volume_readout() {
    for height in [560.0, 620.0, 700.0, 900.0] {
        let mut h = mix_sized(height);
        h.run_steps(4);
        for track in ["Rhythm", "Drums", "Kick", "Snare", "Bass", "Keys"] {
            let fader = h.get_by_role_and_label(Role::Slider, &format!("{track} level")).rect();
            // The readout's click area: the unnamed 15 pt row below the fader, in the same strip.
            let readout = h
                .root()
                .children_recursive()
                .filter(|n| n.accesskit_node().label().is_none())
                .filter_map(|n| n.accesskit_node().bounding_box())
                .find(|r| (r.x0..r.x1).contains(&f64::from(fader.center().x)) && (r.y1 - r.y0 - 15.0).abs() < 0.5 && r.y0 > f64::from(fader.min.y))
                .expect("the volume readout");
            assert!(f64::from(fader.max.y) <= readout.y0, "at {height} pt, {track}'s fader {fader:?} runs into its readout at {}", readout.y0);
        }
    }
}
