//! Mod Delay's window: every parameter has a control in it, each one edits through `mix.insert_param`, and Time, the
//! linked side and a followed song show what plays.

use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::{Value, json};
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp};

const SLOT: usize = 2;

/// A session with a Mod Delay with the settings `params` on a `format` track, and its window open.
fn harness(format: &str, params: Value) -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.engine.execute("track.new", &json!({"name": "Vox", "format": format})).unwrap();
    let track = app.engine.session().track_by_name("Vox").unwrap().id;
    app.engine.execute("mix.insert", &json!({"track": track.0, "slot": SLOT, "plugin": "mod_delay", "params": params})).unwrap();
    app.ui.plugin_windows = vec![(track, SLOT)];
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    (h, track)
}

fn param(h: &Harness<'_, SoundApp>, track: TrackId, id: &str) -> f32 {
    let insert = h.state().engine.session().track(track).unwrap().mixer.inserts[SLOT].clone().unwrap();
    let default = soundcraft_dsp::plugin_info("mod_delay").unwrap().param(id).unwrap().default;
    insert.params.get(id).copied().unwrap_or(default)
}

/// What the knob or fader `name` says it stands at.
fn slider(h: &Harness<'_, SoundApp>, name: &str) -> f64 {
    h.get_by_role_and_label(Role::Slider, name).accesskit_node().numeric_value().unwrap()
}

fn press(h: &mut Harness<'_, SoundApp>, role: Role, name: &str, key: Key) {
    h.get_all_by_role_and_label(role, name).next().unwrap().focus();
    h.run_steps(2);
    h.key_press(key);
    h.run_steps(2);
}

/// The knobs and faders of each side, by name, with the parameter the left side's turns.
const SIDE: [(&str, &str); 7] = [
    ("Time", "time"),
    ("Feedback", "feedback"),
    ("Low-pass", "lpf"),
    ("Groove", "groove"),
    ("Rate", "mod_rate"),
    ("Depth", "mod_depth"),
    ("Mix", "mix"),
];

fn sliders() -> Vec<(String, String)> {
    let mut all: Vec<_> =
        SIDE.iter().flat_map(|(name, id)| [(format!("{name}, left"), (*id).to_owned()), (format!("{name}, right"), format!("right_{id}"))]).collect();
    all.extend([("Tempo", "tempo"), ("Gain, left", "gain_left"), ("Gain, right", "gain_right")].map(|(name, id)| (name.into(), id.into())));
    all
}

/// The buttons, by name, with the parameter each sets and the value it sets.
const BUTTONS: [(&str, &str, f32); 8] = [
    ("Link both sides", "link", 1.0),
    ("Sync to the song", "sync", 1.0),
    ("Flip polarity, left", "polarity_left", 1.0),
    ("Flip polarity, right", "polarity_right", 1.0),
    ("Eighth note, left", "note", 4.0),
    ("Whole note, right", "right_note", 1.0),
    ("Triplet, left", "note_type", 1.0),
    ("Dotted, right", "right_note_type", 2.0),
];

#[test]
fn every_parameter_is_set_by_keyboard_as_an_undo_step() {
    let (mut h, track) = harness("stereo", json!({"link": 0}));
    let info = soundcraft_dsp::plugin_info("mod_delay").unwrap();
    let sliders = sliders();
    let reached = |id: &str| id == "meter" || sliders.iter().any(|(_, k)| k == id) || BUTTONS.iter().any(|(_, k, _)| *k == id);
    let missed: Vec<_> = info.params.iter().filter(|p| !reached(p.id)).map(|p| p.id).collect();
    assert!(missed.is_empty(), "no control for {missed:?}");
    for (name, id) in &sliders {
        let before = param(&h, track, id);
        press(&mut h, Role::Slider, name, Key::ArrowUp);
        assert!(param(&h, track, id) > before, "{name}");
        h.state_mut().engine.undo();
        h.run_steps(1);
        assert_eq!(param(&h, track, id), before, "{name} after Undo");
    }
    for (name, id, set) in BUTTONS {
        // Space plays and stops with a plugin window focused.
        press(&mut h, Role::CheckBox, name, Key::Enter);
        assert_eq!(param(&h, track, id), set, "{name}");
        press(&mut h, Role::CheckBox, name, Key::Enter);
        assert_eq!(param(&h, track, id), 0.0, "{name} pressed again");
        h.state_mut().engine.undo();
        h.state_mut().engine.undo();
        h.run_steps(1);
        assert_eq!(param(&h, track, id), 0.0, "{name} after Undo");
    }
    press(&mut h, Role::ComboBox, "Meter", Key::Enter);
    h.get_by_label("3/4").click();
    h.run_steps(3);
    assert_ne!(param(&h, track, "meter"), info.param("meter").unwrap().default);
}

#[test]
fn the_window_opens_with_every_control_in_sight() {
    let (h, _) = harness("stereo", json!({}));
    let window = h.get_by(|n| n.role() == Role::Window && n.label().is_some_and(|l| l.contains("Mod Delay"))).rect();
    for (name, _) in sliders() {
        let control = h.get_by_role_and_label(Role::Slider, &name).rect();
        assert!(window.contains_rect(control), "{name} at {control:?} in {window:?}");
    }
    let meter = h.get_by_role_and_label(Role::Meter, "Output level, right").rect();
    assert!(window.contains_rect(meter), "{meter:?} in {window:?}");
}

/// A lit note sets the time; Time shows it, and a time set by hand puts the note out, in the same undo step.
#[test]
fn time_shows_the_note_and_takes_over_from_it() {
    let (mut h, track) = harness("stereo", json!({"link": 0, "time": 40.0, "note": 3, "right_time": 40.0, "right_note": 4}));
    let (quarter, eighth) = (slider(&h, "Time, left"), slider(&h, "Time, right"));
    assert!((quarter - 2.0 * eighth).abs() < 0.1 && eighth > 100.0, "{quarter} {eighth}");
    press(&mut h, Role::Slider, "Time, left", Key::ArrowUp);
    assert!(f64::from(param(&h, track, "time")) > quarter);
    assert_eq!((param(&h, track, "note"), param(&h, track, "right_note")), (0.0, 4.0));
    h.state_mut().engine.undo();
    h.run_steps(2);
    assert_eq!((param(&h, track, "time"), param(&h, track, "note")), (40.0, 3.0));
    // Typed into its box.
    h.get_by_role_and_label(Role::SpinButton, "Time, left").focus();
    h.run_steps(2);
    h.get_by_role_and_label(Role::SpinButton, "Time, left").type_text("300");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!((param(&h, track, "time"), param(&h, track, "note")), (300.0, 0.0));
    h.state_mut().engine.undo();
    assert_eq!((param(&h, track, "time"), param(&h, track, "note")), (40.0, 3.0), "one step");
}

/// Linked sides show the same values, also in a session from before there were two, and move together.
#[test]
fn linked_sides_show_and_take_the_same_values() {
    let (mut h, track) = harness("stereo", json!({}));
    {
        let insert = h.state_mut().engine.session_mut().track_mut(track).unwrap().mixer.inserts[SLOT].as_mut().unwrap();
        insert.params.clear();
        insert.params.insert("feedback".into(), 60.0);
    }
    h.run_steps(2);
    assert_eq!(slider(&h, "Feedback, right"), 60.0);
    press(&mut h, Role::Slider, "Feedback, right", Key::ArrowUp);
    assert!(param(&h, track, "feedback") > 60.0);
    assert_eq!(slider(&h, "Feedback, left"), slider(&h, "Feedback, right"));
}

#[test]
fn a_mono_track_leaves_the_right_side_out_of_use() {
    let (h, _) = harness("mono", json!({}));
    let disabled = |name: &str| h.get_by_role_and_label(Role::Slider, name).accesskit_node().is_disabled();
    for (name, _) in SIDE.iter().chain(&[("Gain", "")]) {
        assert!(disabled(&format!("{name}, right")) && !disabled(&format!("{name}, left")), "{name}");
    }
}

#[test]
fn sync_shows_the_songs_tempo_and_meter() {
    let (mut h, track) = harness("stereo", json!({"note": 3, "tempo": 60.0}));
    let own = slider(&h, "Time, left");
    press(&mut h, Role::CheckBox, "Sync to the song", Key::Enter);
    let song = h.state().engine.session().tempo.tempo_at_tick(0);
    assert!((slider(&h, "Time, left") - 60_000.0 / song).abs() < 0.1 && slider(&h, "Time, left") < own);
    let said = h.get_by_label_contains("Tempo, ");
    assert!(said.accesskit_node().value().unwrap().contains(&format!("{song:.0}")));
    assert!(h.get_by_role_and_label(Role::Slider, "Tempo").accesskit_node().is_disabled());
    assert_eq!(param(&h, track, "tempo"), 60.0, "the window's own tempo stays");
}

#[test]
fn each_sides_levels_show_in_their_own_meter() {
    let (mut h, track) = harness("stereo", json!({}));
    h.state_mut().meters.entry(track).or_default().insert_levels[SLOT] = [[0.5, 0.1], [0.05, 0.0]];
    h.step();
    let level = |name: &str| h.get_by_role_and_label(Role::Meter, name).accesskit_node().numeric_value().unwrap();
    let [a, b, c, d] = ["Input level, left", "Input level, right", "Output level, left", "Output level, right"].map(level);
    assert!(a > b && b > c && c > d, "{a} {b} {c} {d}");
}

/// A slow song's whole note lasts longer than Time can be set to: it shows its real length, and Time still takes over.
#[test]
fn time_shows_a_note_longer_than_its_own_range() {
    let (mut h, track) = harness("stereo", json!({"link": 0, "time": 40.0, "note": 1, "tempo": 60.0}));
    let longest = soundcraft_dsp::plugin_info("mod_delay").unwrap().param("time").unwrap().max;
    assert!((slider(&h, "Time, left") - 4000.0).abs() < 1.0, "{}", slider(&h, "Time, left"));
    h.get_by_role_and_label(Role::SpinButton, "Time, left").focus();
    h.run_steps(2);
    h.get_by_role_and_label(Role::SpinButton, "Time, left").type_text(&longest.to_string());
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!((param(&h, track, "time"), param(&h, track, "note")), (longest, 0.0));
    assert_eq!(slider(&h, "Time, left"), f64::from(longest));
}

#[test]
fn the_tempo_shows_once_with_sync_off_in_the_flat_look() {
    let (mut h, _) = harness("stereo", json!({"sync": 0, "tempo": 97.0}));
    h.state_mut().run("ui.plugin_skin", json!({"plugin": "mod_delay", "skin": "flat"})).unwrap();
    h.run_steps(8);
    let field = h.get_by_role_and_label(Role::SpinButton, "Tempo").rect();
    let read = |shape: &egui::Shape| match shape {
        egui::Shape::Text(t) if t.opacity_factor > 0.0 && field.contains(t.visual_bounding_rect().center()) => Some(t.galley.text().to_owned()),
        _ => None,
    };
    let shown: Vec<_> = h.output().shapes.iter().filter_map(|shape| read(&shape.shape)).collect();
    assert_eq!(shown.len(), 1, "{shown:?}");
}
