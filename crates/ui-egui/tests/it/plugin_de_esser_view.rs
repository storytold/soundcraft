//! The De-Esser's window: every parameter has a control in it, each one edits through `mix.insert_params`, and the
//! drawn parts say what they show.

use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp};

const SLOT: usize = 4;

/// The demo session with a de-esser in a free insert slot of its first track, and its window open.
fn harness() -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let track = app.engine.session().tracks[0].id;
    app.engine.execute("mix.insert", &json!({"track": track.0, "slot": SLOT, "plugin": "de_esser"})).unwrap();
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
    let default = soundcraft_dsp::plugin_info("de_esser").unwrap().param(id).unwrap().default;
    insert.params.get(id).copied().unwrap_or(default)
}

/// The knobs in the window, by name, with the parameter each one sets.
const KNOBS: [(&str, &str); 3] = [("Freq", "freq"), ("Range", "range"), ("Threshold", "threshold")];
/// Its switches, each named as it is pressed to change.
const SWITCHES: [(&str, &str); 2] = [("Off, HF Only", "hf_only"), ("On, Listen", "listen")];

#[test]
fn every_parameter_turns_by_keyboard_as_an_undo_step() {
    let (mut h, track) = harness();
    let info = soundcraft_dsp::plugin_info("de_esser").unwrap();
    assert!(info.params.iter().all(|p| KNOBS.iter().chain(&SWITCHES).any(|(_, id)| *id == p.id)), "a parameter has no control");
    for (name, id) in KNOBS {
        let before = param(&h, track, id);
        // Away from the end the value starts at.
        let key = if info.param(id).unwrap().to_normalized(before) > 0.5 { Key::ArrowDown } else { Key::ArrowUp };
        h.get_by_role_and_label(Role::Slider, name).focus();
        h.run_steps(2);
        h.key_press(key);
        h.run_steps(2);
        assert_ne!(param(&h, track, id), before, "{name}");
        h.state_mut().engine.undo();
        h.run_steps(1);
        assert_eq!(param(&h, track, id), before, "{name} after Undo");
    }
    for (name, id) in SWITCHES {
        let before = param(&h, track, id);
        h.get_by_label(name).focus();
        h.run_steps(2);
        // Space plays and stops with a plugin window focused.
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert_ne!(param(&h, track, id), before, "{name}");
        h.state_mut().engine.undo();
        h.run_steps(1);
        assert_eq!(param(&h, track, id), before, "{name} after Undo");
    }
}

#[test]
fn the_window_opens_with_every_control_in_sight() {
    let (h, _) = harness();
    let window = h.get_by(|n| n.role() == Role::Window && n.label().is_some_and(|l| l.contains("De-Esser"))).rect();
    for (name, _) in KNOBS {
        let knob = h.get_by_role_and_label(Role::Slider, name).rect();
        assert!(window.contains_rect(knob), "{name} at {knob:?} in {window:?}");
    }
}

/// The window says how much is taken off now, and that Range is the most it can be.
#[test]
fn the_display_says_what_is_taken_off_and_the_most() {
    let (mut h, track) = harness();
    let mut says = |range: f32, taken: f32| {
        h.state_mut().run("mix.insert_params", json!({"track": track.0, "slot": SLOT, "params": {"range": range}})).unwrap();
        h.state_mut().meters.entry(track).or_default().insert_gr[SLOT] = taken;
        h.step();
        let said = h.get_by_role_and_label(Role::Image, "Level taken off by frequency").accesskit_node().value().unwrap();
        let numbers: Vec<f32> = said.split(' ').filter_map(|word| word.parse().ok()).collect();
        (numbers[0], numbers[1])
    };
    let (rest, loud) = (says(12.0, 0.0), says(24.0, 9.0));
    assert_eq!(rest, (0.0, 12.0));
    assert!(loud.0 > 0.0 && loud.0 <= 9.0 && loud.1 == 24.0, "{loud:?}");
}
