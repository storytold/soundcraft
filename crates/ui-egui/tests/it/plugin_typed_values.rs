//! Typing an exact value into a plugin window's parameter list.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp};

fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

/// Kick's EQ 7-Band window, with Input at 6 dB.
fn kick_eq() -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.run("mix.insert_param", json!({"track": kick.0, "slot": 0, "param": "input_gain", "value": 6.0})).unwrap();
    app.engine.end_merge();
    app.ui.plugin_windows = vec![(kick, 0)];
    (harness(app), kick)
}

fn value(h: &Harness<'_, SoundApp>, track: TrackId, id: &str) -> f32 {
    let p = soundcraft_dsp::plugin_info("eq_7band").unwrap().param(id).unwrap();
    h.state().engine.session().track(track).unwrap().mixer.inserts[0].as_ref().unwrap().params.get(id).copied().unwrap_or(p.default)
}

fn undo_steps(h: &Harness<'_, SoundApp>) -> usize {
    h.state().engine.undo_history().len()
}

fn key(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

/// Focuses the value field named `label`, replaces its text with `text` and ends with `end`.
fn type_into(h: &mut Harness<'_, SoundApp>, label: &str, text: &str, end: Key) {
    h.get_by_role_and_label(Role::SpinButton, label).focus();
    h.run_steps(2);
    h.event(Event::Key { key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
    h.run_steps(1);
    h.event(Event::Text(text.into()));
    h.run_steps(2);
    key(h, end);
}

#[test]
fn a_value_field_is_a_spin_button_named_by_its_parameter() {
    let (h, _) = kick_eq();
    for label in ["Input", "HMF Freq", "LMF Q"] {
        let field = h.get_by_role_and_label(Role::SpinButton, label);
        assert!(field.value().is_some_and(|v| !v.is_empty()), "{label}'s field has no value");
    }
}

#[test]
fn a_typed_value_with_its_unit_applies_on_enter_in_one_undo_step() {
    let (mut h, kick) = kick_eq();
    let steps = undo_steps(&h);
    type_into(&mut h, "Input", "-6 dB", Key::Enter);
    assert_eq!(value(&h, kick, "input_gain"), -6.0);
    assert_eq!(undo_steps(&h), steps + 1, "a typed value is not one undo step");
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(value(&h, kick, "input_gain"), 6.0, "undo did not bring Input back");
}

#[test]
fn a_k_types_thousands_into_a_frequency() {
    let (mut h, kick) = kick_eq();
    type_into(&mut h, "HMF Freq", "2.5k", Key::Enter);
    assert_eq!(value(&h, kick, "high_mid_freq"), 2500.0);
}

#[test]
fn escape_leaves_the_value_as_it_was() {
    let (mut h, kick) = kick_eq();
    let steps = undo_steps(&h);
    type_into(&mut h, "Input", "-12", Key::Escape);
    assert_eq!(value(&h, kick, "input_gain"), 6.0, "Escape applied the typed value");
    assert_eq!(undo_steps(&h), steps, "Escape added an undo step");
}

#[test]
fn text_that_is_no_value_changes_nothing() {
    let (mut h, kick) = kick_eq();
    let steps = undo_steps(&h);
    for text in ["loud", "5 ms"] {
        type_into(&mut h, "Input", text, Key::Enter);
        assert_eq!(value(&h, kick, "input_gain"), 6.0, "{text:?} changed Input");
    }
    assert_eq!(undo_steps(&h), steps, "refused text added an undo step");
}

#[test]
fn a_value_past_the_range_is_held_to_its_end() {
    let (mut h, kick) = kick_eq();
    let input = soundcraft_dsp::plugin_info("eq_7band").unwrap().param("input_gain").unwrap();
    type_into(&mut h, "Input", "99 dB", Key::Enter);
    assert_eq!(value(&h, kick, "input_gain"), input.max);
}
