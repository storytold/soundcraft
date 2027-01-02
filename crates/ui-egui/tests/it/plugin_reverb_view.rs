//! The Reverb's window: every parameter has a control in it, each one edits through `mix.insert_params`, every look keeps
//! them all where they are, and the drawn parts say what they show.

use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::skin::Look;
use soundcraft_ui_egui::{Services, SoundApp};

const SLOT: usize = 4;

/// The demo session with a Reverb in a free insert slot of its first track, and its window open.
fn harness() -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let track = app.engine.session().tracks[0].id;
    app.engine.execute("mix.insert", &json!({"track": track.0, "slot": SLOT, "plugin": "reverb"})).unwrap();
    app.run("ui.plugin_skin", json!({"skin": "stock"})).unwrap();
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
    let default = soundcraft_dsp::plugin_info(&insert.plugin).unwrap().param(id).unwrap().default;
    insert.params.get(id).copied().unwrap_or(default)
}

fn set(h: &mut Harness<'_, SoundApp>, track: TrackId, params: serde_json::Value) {
    h.state_mut().run("mix.insert_params", json!({"track": track.0, "slot": SLOT, "params": params})).unwrap();
}

/// The knobs and faders by name, with the parameter each one sets.
const KNOBS: [(&str, &str); 9] = [
    ("Gain, input", "input_gain"),
    ("Pre-Delay", "pre_delay"),
    ("Diffusion", "diffusion"),
    ("Decay", "decay"),
    ("HF Damping", "damping"),
    ("Low-Pass", "lpf"),
    ("Low Cut", "low_cut"),
    ("Mix", "mix"),
    ("Width", "width"),
];
/// The same for the buttons that pick one of a few.
const CHOICES: [(&str, &str); 2] = [("Plate, Type", "type"), ("Large, Size", "size")];

#[test]
fn every_parameter_is_set_by_keyboard_as_an_undo_step() {
    let (mut h, track) = harness();
    let info = soundcraft_dsp::plugin_info("reverb").unwrap();
    let reached = |id: &str| KNOBS.iter().chain(&CHOICES).any(|(_, k)| *k == id);
    assert!(info.params.iter().all(|p| reached(p.id)), "a parameter has no control");
    for (name, id) in KNOBS.into_iter().chain(CHOICES) {
        let before = param(&h, track, id);
        let p = info.param(id).unwrap();
        // Space plays and stops with a plugin window focused. A knob turns away from the end its value starts at.
        let key = match p.choices {
            [] if p.to_normalized(before) > 0.5 => Key::ArrowDown,
            [] => Key::ArrowUp,
            _ => Key::Enter,
        };
        if p.choices.is_empty() {
            h.get_by_role_and_label(Role::Slider, name).focus();
        } else {
            h.get_by_label(name).focus();
        }
        h.run_steps(2);
        h.key_press(key);
        h.run_steps(2);
        assert_ne!(param(&h, track, id), before, "{name}");
        h.state_mut().engine.undo();
        h.run_steps(1);
        assert_eq!(param(&h, track, id), before, "{name} after Undo");
    }
}

/// Whether a picture of a skin is drawn.
fn shows_pictures(h: &Harness<'_, SoundApp>) -> bool {
    let textures = h.ctx.tex_manager();
    let textures = textures.read();
    let mut drawn = h.output().shapes.iter().map(|shape| shape.shape.texture_id());
    drawn.any(|id| textures.meta(id).is_some_and(|texture| texture.name.contains("skins")))
}

#[test]
fn every_look_has_every_control_in_sight_and_in_the_same_place() {
    let (mut h, _) = harness();
    let mut controls = |look: Look| {
        h.state_mut().run("ui.plugin_skin", json!({"plugin": "reverb", "skin": look.id()})).unwrap();
        h.run_steps(8);
        let pictured = matches!(look, Look::Metal | Look::Hardware);
        for _ in 0..1200 {
            if shows_pictures(&h) == pictured {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            h.run_steps(1);
        }
        assert_eq!(shows_pictures(&h), pictured, "{look:?}");
        let window = h.get_by(|n| n.role() == Role::Window && n.label().is_some_and(|l| l.contains("Reverb"))).rect();
        KNOBS.map(|(name, _)| {
            let knob = h.get_by_role_and_label(Role::Slider, name).rect();
            assert!(window.contains_rect(knob), "{look:?}: {name} at {knob:?} in {window:?}");
            knob
        })
    };
    let stock = controls(Look::Stock);
    for look in [Look::Flat, Look::Metal, Look::Hardware] {
        assert_eq!(controls(look), stock, "{look:?}");
    }
}

/// A Non-linear burst follows Decay only up to a limit, so a longer Decay says so; the other types take the whole of it.
#[test]
fn the_reverb_says_when_its_type_stops_before_decay() {
    let (mut h, track) = harness();
    let mut stops = |kind: &str| {
        h.get_by_label(&format!("{kind}, Type")).click();
        h.run_steps(3);
        set(&mut h, track, json!({"decay": 9.0}));
        h.run_steps(3);
        h.query_by_label_contains("This type stops after").is_some()
    };
    assert!(stops("Non-linear"));
    assert!(!stops("Church"));
}

#[test]
fn a_type_that_stops_early_shows_one_time_not_two_on_top_of_each_other() {
    let (mut h, track) = harness();
    set(&mut h, track, json!({"type": 6, "decay": 8.0}));
    h.state_mut().run("ui.plugin_skin", json!({"plugin": "reverb", "skin": "flat"})).unwrap();
    h.run_steps(8);
    let field = h.get_by_role_and_label(Role::SpinButton, "Decay").rect();
    let read = |shape: &egui::Shape| match shape {
        egui::Shape::Text(t) if t.opacity_factor > 0.0 && field.contains(t.visual_bounding_rect().center()) => Some(t.galley.text().to_owned()),
        _ => None,
    };
    let shown: Vec<_> = h.output().shapes.iter().filter_map(|shape| read(&shape.shape)).collect();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(!shown[0].starts_with('8'), "{shown:?}");
}

#[test]
fn the_reverbs_input_meter_follows_its_gain() {
    let (mut h, track) = harness();
    let mut levels = |gain: f32| {
        set(&mut h, track, json!({"input_gain": gain}));
        h.state_mut().meters.entry(track).or_default().insert_levels[SLOT] = [[0.5, 0.1], [0.05, 0.02]];
        h.step();
        ["Input level, left", "Input level, right", "Output level, left", "Output level, right"]
            .map(|name| h.get_by_role_and_label(Role::Meter, name).accesskit_node().numeric_value().unwrap())
    };
    let (flat, turned_down) = (levels(0.0), levels(-12.0));
    assert!(flat.is_sorted_by(|a, b| a > b), "{flat:?}");
    assert!(turned_down[0] < flat[0] && turned_down[1] < flat[1], "{turned_down:?} against {flat:?}");
    // The bars fall with the time between two frames, so the output may have moved a little.
    let moved = |i: usize| flat[i] - turned_down[i];
    assert!(moved(2) < moved(0) / 2.0 && moved(3) < moved(1) / 2.0, "{turned_down:?} against {flat:?}");
}
