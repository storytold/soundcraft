//! The Mix window follows track folders: closing a folder takes its members' strips away, as in the
//! Edit window, a frame encloses each open folder's members, and the button on a folder's strip opens
//! and closes it from the keyboard.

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

/// The folder button's accessible name: the folder's name and whether it is open.
fn button(open: bool) -> String {
    format!("Drums folder, {}", if open { "open" } else { "closed" })
}

#[test]
fn the_folder_button_opens_and_closes_its_folder_from_the_keyboard() {
    let mut h = mix();
    assert_eq!(h.get_by_role_and_label(Role::Button, &button(true)).accesskit_node().toggled(), Some(Toggled::True));
    assert!(
        column(&h, "Drums").contains(h.get_by_role_and_label(Role::Button, &button(true)).rect().center().x),
        "the button is on the folder's strip"
    );
    assert!(h.query_by_role_and_label(Role::Button, "Kick folder, open").is_none(), "a track's strip has no folder button");

    h.get_by_role_and_label(Role::Button, &button(true)).focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(!h.state().engine.session().tracks.iter().any(|t| t.name == "Drums" && t.folder_open), "Enter closed the folder");
    let closed_name = button(false);
    let closed = h.get_by_role_and_label(Role::Button, &closed_name);
    assert_eq!(closed.accesskit_node().toggled(), Some(Toggled::False));
    assert!(closed.is_focused(), "focus stays on the button");
    assert!(!strips(&h).contains(&"Kick".to_owned()));

    h.key_press(Key::Space);
    h.run_steps(3);
    assert_eq!(h.get_by_role_and_label(Role::Button, &button(true)).accesskit_node().toggled(), Some(Toggled::True), "Space opened it again");
    assert!(strips(&h).contains(&"Kick".to_owned()));
}

/// A strip's column: its fader starts 4 pt in from the column's left edge, and a wide strip is 98 pt.
fn column(h: &Harness<'_, SoundApp>, track: &str) -> egui::Rangef {
    let x = h.get_by_role_and_label(Role::Slider, &format!("{track} level")).rect().min.x - 4.0;
    egui::Rangef::new(x, x + 98.0)
}

/// A frame's horizontal reach, read from its node, which spans the frame's top edge.
fn frame(h: &Harness<'_, SoundApp>, name: &str) -> egui::Rangef {
    h.get_by_role_and_label(Role::Group, name).rect().x_range()
}

#[test]
fn a_frame_encloses_exactly_its_folders_members_and_nested_frames_nest() {
    let h = mix();
    let rhythm = frame(&h, "Rhythm folder: Drums, Kick, Snare, Bass");
    let drums = frame(&h, "Drums folder: Kick, Snare");
    for (range, inside, outside) in
        [(rhythm, &["Drums", "Kick", "Snare", "Bass"][..], &["Rhythm", "Keys"][..]), (drums, &["Kick", "Snare"], &["Drums", "Bass"])]
    {
        for track in inside {
            assert!(range.contains(fader_x(&h, track)), "{track}'s strip is outside its folder's frame");
        }
        for track in outside {
            assert!(!range.contains(fader_x(&h, track)), "{track}'s strip is inside a frame it doesn't belong to");
        }
    }
    assert!(rhythm.min < drums.min && drums.max < rhythm.max, "the nested frame {drums:?} sits inside its parent's {rhythm:?}");
}

#[test]
fn a_closed_folder_has_no_frame_and_its_strip_stays_in_its_parents() {
    let mut h = mix();
    toggle(&mut h, "Drums", false);
    assert!(h.query_by_role_and_label(Role::Group, "Drums folder: Kick, Snare").is_none());
    assert!(h.get_all_by_role(Role::Group).all(|n| !n.accesskit_node().label().unwrap_or_default().starts_with("Drums folder")));
    assert!(frame(&h, "Rhythm folder: Drums, Bass").contains(fader_x(&h, "Drums")));
}

/// Moves `track` to just before `before` in the track order; membership is left as it is.
fn move_before(h: &mut Harness<'_, SoundApp>, track: &str, before: &str) {
    let index = |h: &Harness<'_, SoundApp>, name: &str| h.state().engine.session().tracks.iter().position(|t| t.name == name).unwrap();
    let (from, to) = (index(h, track), index(h, before));
    h.state_mut().run("track.move", json!({"track": track, "to": if from < to { to - 1 } else { to }})).unwrap();
    h.run_steps(3);
}

/// The centre of a strip's fader, which sits inside that strip's column.
fn fader_x(h: &Harness<'_, SoundApp>, track: &str) -> f32 {
    h.get_by_role_and_label(Role::Slider, &format!("{track} level")).rect().center().x
}

#[test]
fn a_folder_moved_after_its_members_keeps_its_button_and_frames_only_its_members() {
    let mut h = mix();
    move_before(&mut h, "Drums", "Bass");
    assert_eq!(strips(&h), ["Rhythm", "Kick", "Snare", "Drums", "Bass", "Keys"], "Drums now follows its members");

    let button = h.get_by_role_and_label(Role::Button, &button(true)).rect();
    assert!(column(&h, "Drums").contains(button.center().x), "the button is on the folder's strip");
    let drums = frame(&h, "Drums folder: Kick, Snare");
    assert!(drums.contains(fader_x(&h, "Kick")) && !drums.contains(fader_x(&h, "Drums")), "the frame holds the members, not the folder");
}

#[test]
fn a_track_between_a_folders_members_splits_its_frame_into_two_named_frames() {
    let mut h = mix();
    move_before(&mut h, "Keys", "Snare");
    assert_eq!(strips(&h), ["Rhythm", "Drums", "Kick", "Keys", "Snare", "Bass"]);

    for name in ["Drums folder: Kick", "Drums folder: Snare", "Rhythm folder: Drums, Kick", "Rhythm folder: Snare, Bass"] {
        assert!(h.query_by_role_and_label(Role::Group, name).is_some(), "no frame named {name:?}");
    }
    assert!(!frame(&h, "Drums folder: Kick").contains(fader_x(&h, "Keys")) && !frame(&h, "Drums folder: Snare").contains(fader_x(&h, "Keys")));
}

/// In a window too short for the strips' controls, the Mix scrolls down to their bottom rows instead
/// of cutting them off.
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

/// At any window height every fader still ends above its volume readout, the folder strip's narrowed one
/// included, whatever the sections above it need, scrolling if the window is short.
#[test]
fn a_fader_never_runs_into_its_volume_readout() {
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
