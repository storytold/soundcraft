//! Typing an exact value into a plugin window's parameter list.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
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
    if text.is_empty() {
        // Empty text replaces nothing; Backspace clears the selected value.
        key(h, Key::Backspace);
    } else {
        h.event(Event::Text(text.into()));
        h.run_steps(2);
    }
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

/// Whether Kick's first plugin window shows, inside itself, that an entry was refused.
fn said_refused(h: &Harness<'_, SoundApp>, kick: TrackId) -> bool {
    let window = h.ctx.memory(|m| m.area_rect(egui::Id::unique(("plugin", kick.0, 0usize)))).unwrap();
    h.query_all_by_label_contains("Not a value for this parameter").any(|n| window.contains_rect(n.rect()))
}

#[test]
fn a_drag_on_a_slider_is_one_undo_step() {
    let (mut h, kick) = kick_eq();
    let from = h.get_by_role_and_label(Role::Slider, "Input").rect().center();
    let steps = undo_steps(&h);
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    h.event(Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    for i in 1..=6 {
        h.event(Event::PointerMoved(from + vec2(6.0 * i as f32, 0.0)));
        h.run_steps(1);
    }
    let to = from + vec2(36.0, 0.0);
    h.event(Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_ne!(value(&h, kick, "input_gain"), 6.0, "the drag did not move Input");
    assert_eq!(undo_steps(&h), steps + 1, "a drag is not one undo step");
}

#[test]
fn a_scrub_on_a_value_field_is_one_undo_step() {
    let (mut h, kick) = kick_eq();
    let from = h.get_by_role_and_label(Role::SpinButton, "Input").rect().center();
    let steps = undo_steps(&h);
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    h.event(Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    for i in 1..=6 {
        h.event(Event::PointerMoved(from + vec2(6.0 * i as f32, 0.0)));
        h.run_steps(1);
    }
    let to = from + vec2(36.0, 0.0);
    h.event(Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_ne!(value(&h, kick, "input_gain"), 6.0, "the scrub did not move Input");
    assert_eq!(undo_steps(&h), steps + 1, "a scrub on the value field is not one undo step");
}

/// Escape during a scrub puts the value back and leaves no undo step, which would change nothing.
#[test]
fn escape_during_a_scrub_puts_the_value_back() {
    let (mut h, kick) = kick_eq();
    let from = h.get_by_role_and_label(Role::SpinButton, "Input").rect().center();
    let steps = undo_steps(&h);
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    h.event(Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    for i in 1..=6 {
        h.event(Event::PointerMoved(from + vec2(6.0 * i as f32, 0.0)));
        h.run_steps(1);
    }
    assert_ne!(value(&h, kick, "input_gain"), 6.0, "the scrub did not move Input");
    key(&mut h, Key::Escape);
    let to = from + vec2(36.0, 0.0);
    h.event(Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(value(&h, kick, "input_gain"), 6.0, "Escape kept the scrubbed value");
    assert_eq!(undo_steps(&h), steps, "the cancelled scrub left an undo step");
}

/// Escape during a scrub of a parameter the insert holds no value for (it reads its default)
/// leaves it without one, and leaves the history as it was: no undo step, and Redo still there.
#[test]
fn escape_during_a_scrub_writes_no_default_and_keeps_redo() {
    let (mut h, kick) = kick_eq();
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    // A session can hold no value for a parameter; the demo stores them all, so drop Input's.
    h.state_mut().engine.session_mut().track_mut(kick).unwrap().mixer.inserts[0].as_mut().unwrap().params.remove("input_gain");
    let held = |h: &Harness<'_, SoundApp>| {
        h.state().engine.session().track(kick).unwrap().mixer.inserts[0].as_ref().unwrap().params.contains_key("input_gain")
    };
    assert!(!held(&h), "Input already holds a value");
    let (steps, redo) = (undo_steps(&h), h.state().engine.redo_label().map(str::to_string));
    assert!(redo.is_some());
    h.run_steps(2);
    let from = h.get_by_role_and_label(Role::SpinButton, "Input").rect().center();
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    h.event(Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    for i in 1..=6 {
        h.event(Event::PointerMoved(from + vec2(6.0 * i as f32, 0.0)));
        h.run_steps(1);
    }
    assert!(held(&h), "the scrub did not move Input");
    key(&mut h, Key::Escape);
    let to = from + vec2(36.0, 0.0);
    h.event(Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert!(!held(&h), "Escape wrote a value for Input");
    assert_eq!(undo_steps(&h), steps, "the cancelled scrub left an undo step");
    assert_eq!(h.state().engine.redo_label().map(str::to_string), redo, "the cancelled scrub cleared Redo");
}

/// Presses on `from` and drags right over `frames` passes; returns where the pointer is.
fn press_and_drag(h: &mut Harness<'_, SoundApp>, from: egui::Pos2, frames: usize) -> egui::Pos2 {
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    h.event(Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    for i in 1..=frames {
        h.event(Event::PointerMoved(from + vec2(6.0 * i as f32, 0.0)));
        h.run_steps(1);
    }
    from + vec2(6.0 * frames as f32, 0.0)
}

fn release(h: &mut Harness<'_, SoundApp>, at: egui::Pos2) {
    h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

/// Escape during a second scrub takes back only that scrub: the first, let go before it began,
/// keeps its value and its undo step.
#[test]
fn escape_during_a_second_scrub_keeps_the_first() {
    let (mut h, kick) = kick_eq();
    let steps = undo_steps(&h);
    let from = h.get_by_role_and_label(Role::SpinButton, "Input").rect().center();
    let to = press_and_drag(&mut h, from, 6);
    release(&mut h, to);
    let first = value(&h, kick, "input_gain");
    assert_ne!(first, 6.0, "the scrub did not move Input");
    let to = press_and_drag(&mut h, from, 4);
    assert_ne!(value(&h, kick, "input_gain"), first, "the second scrub did not move Input");
    key(&mut h, Key::Escape);
    release(&mut h, to);
    assert_eq!(value(&h, kick, "input_gain"), first, "Escape took back the first scrub too");
    assert_eq!(undo_steps(&h), steps + 1, "the first scrub's step is gone, or the second left one");
}

/// After a scrub is let go, Escape on a press that moves nothing, and Escape over typed text,
/// leave the scrub's value and its undo step alone.
#[test]
fn escape_after_a_finished_scrub_keeps_it() {
    let (mut h, kick) = kick_eq();
    let steps = undo_steps(&h);
    let from = h.get_by_role_and_label(Role::SpinButton, "Input").rect().center();
    let to = press_and_drag(&mut h, from, 6);
    release(&mut h, to);
    let first = value(&h, kick, "input_gain");
    assert_ne!(first, 6.0, "the scrub did not move Input");
    let at = press_and_drag(&mut h, from, 0);
    key(&mut h, Key::Escape);
    release(&mut h, at);
    assert_eq!((value(&h, kick, "input_gain"), undo_steps(&h)), (first, steps + 1), "Escape on a still press undid the scrub");
    type_into(&mut h, "Input", "-3 dB", Key::Escape);
    assert_eq!((value(&h, kick, "input_gain"), undo_steps(&h)), (first, steps + 1), "Escape over typed text undid the scrub");
}

/// A scrub on the value field begins a gesture of its own even when a merge of the same
/// parameter is still open when its drag begins (here one left by a command while the pointer is
/// down on the field, so the app does not end it): Escape on the scrub keeps that earlier change.
#[test]
fn escape_during_a_scrub_keeps_a_change_still_merging_when_it_began() {
    let (mut h, kick) = kick_eq();
    let steps = undo_steps(&h);
    let from = h.get_by_role_and_label(Role::SpinButton, "Input").rect().center();
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    h.event(Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    let gesture = format!("param:{}:0:input_gain", kick.0);
    h.state_mut()
        .engine
        .execute_merged("mix.insert_param", &json!({"track": kick.0, "slot": 0, "param": "input_gain", "value": 3.0}), &gesture)
        .unwrap();
    for i in 1..=4 {
        h.event(Event::PointerMoved(from + vec2(6.0 * i as f32, 0.0)));
        h.run_steps(1);
    }
    assert_ne!(value(&h, kick, "input_gain"), 3.0, "the scrub did not move Input");
    key(&mut h, Key::Escape);
    release(&mut h, from + vec2(24.0, 0.0));
    assert_eq!(value(&h, kick, "input_gain"), 3.0, "Escape took back the earlier change too");
    assert_eq!(undo_steps(&h), steps + 1, "the earlier change's step is gone, or the scrub left one");
}

/// Escape puts the value from before the scrub back even when a change elsewhere during the scrub
/// split it into two undo steps, and keeps that other change.
#[test]
fn escape_after_a_change_during_the_scrub_puts_the_value_back() {
    let (mut h, kick) = kick_eq();
    let from = h.get_by_role_and_label(Role::SpinButton, "Input").rect().center();
    let at = press_and_drag(&mut h, from, 3);
    assert_ne!(value(&h, kick, "input_gain"), 6.0, "the scrub did not move Input");
    h.state_mut().engine.execute("mix.pan", &json!({"track": kick.0, "pan": 0.5})).unwrap();
    let pan = h.state().engine.session().track(kick).unwrap().mixer.pan.clone();
    for i in 1..=3 {
        h.event(Event::PointerMoved(at + vec2(6.0 * i as f32, 0.0)));
        h.run_steps(1);
    }
    key(&mut h, Key::Escape);
    release(&mut h, at + vec2(18.0, 0.0));
    assert_eq!(value(&h, kick, "input_gain"), 6.0, "Escape stopped where the change split the scrub");
    assert_eq!(h.state().engine.session().track(kick).unwrap().mixer.pan, pan, "Escape took back the change made elsewhere");
}

/// An edit to the same parameter made by something else during the scrub wins: the field lets go
/// of the scrub (its value changed under it), so neither more dragging nor Escape writes over it.
#[test]
fn escape_keeps_an_edit_to_the_same_parameter_made_during_the_scrub() {
    let (mut h, kick) = kick_eq();
    let from = h.get_by_role_and_label(Role::SpinButton, "Input").rect().center();
    let at = press_and_drag(&mut h, from, 3);
    assert_ne!(value(&h, kick, "input_gain"), 6.0, "the scrub did not move Input");
    h.state_mut().engine.execute("mix.insert_param", &json!({"track": kick.0, "slot": 0, "param": "input_gain", "value": 3.0})).unwrap();
    for i in 1..=3 {
        h.event(Event::PointerMoved(at + vec2(6.0 * i as f32, 0.0)));
        h.run_steps(1);
    }
    assert_eq!(value(&h, kick, "input_gain"), 3.0, "the scrub wrote over the other edit");
    key(&mut h, Key::Escape);
    release(&mut h, at + vec2(18.0, 0.0));
    assert_eq!(value(&h, kick, "input_gain"), 3.0, "Escape wrote over the other edit");
}

/// A parameter shown in whole numbers (semitones) moves by a whole one per arrow press, so each
/// press shows in the field.
#[test]
fn an_arrow_press_moves_a_whole_number_readout() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.run("mix.insert", json!({"track": kick.0, "slot": 2, "plugin": "pitch_shifter"})).unwrap();
    app.engine.end_merge();
    app.ui.plugin_windows = vec![(kick, 2)];
    let mut h = harness(app);
    let semitones = |h: &Harness<'_, SoundApp>| {
        h.state().engine.session().track(kick).unwrap().mixer.inserts[2].as_ref().unwrap().params.get("semitones").copied()
    };
    let before = semitones(&h).unwrap_or(0.0);
    h.get_by_role_and_label(Role::SpinButton, "Semitones").focus();
    h.run_steps(2);
    key(&mut h, Key::ArrowUp);
    let after = semitones(&h).unwrap_or(0.0);
    assert!(after - before >= 0.5, "one Up press moved Semitones from {before} to {after}, which the readout doesn't show");
}

#[test]
fn blank_text_is_refused_and_said_so() {
    let (mut h, kick) = kick_eq();
    let steps = undo_steps(&h);
    type_into(&mut h, "Input", "", Key::Enter);
    h.run_steps(2);
    assert_eq!(value(&h, kick, "input_gain"), 6.0, "blank text changed Input");
    assert_eq!(undo_steps(&h), steps, "blank text added an undo step");
    assert!(said_refused(&h, kick), "the window did not say blank text was refused");
}

#[test]
fn refused_text_is_said_so_in_the_window_until_a_value_applies() {
    let (mut h, kick) = kick_eq();
    type_into(&mut h, "Input", "loud", Key::Enter);
    h.run_steps(2);
    assert!(said_refused(&h, kick), "the window did not say the text was refused");
    type_into(&mut h, "Input", "-3", Key::Enter);
    h.run_steps(2);
    assert!(!said_refused(&h, kick), "the refusal stayed after a value applied");
}

#[test]
fn a_refusal_goes_with_its_window() {
    let (mut h, kick) = kick_eq();
    type_into(&mut h, "Input", "loud", Key::Enter);
    h.run_steps(2);
    assert!(said_refused(&h, kick), "the window did not say the text was refused");
    h.state_mut().close_plugin_window((kick, 0));
    h.run_steps(2);
    h.state_mut().ui.plugin_windows = vec![(kick, 0)];
    h.run_steps(4);
    assert!(!said_refused(&h, kick), "a reopened window still showed the refusal from before it closed");
}

#[test]
fn a_ratio_with_more_after_it_is_refused() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.ui.plugin_windows = vec![(kick, 1)];
    let mut h = harness(app);
    let ratio =
        |h: &Harness<'_, SoundApp>| h.state().engine.session().track(kick).unwrap().mixer.inserts[1].as_ref().unwrap().params.get("ratio").copied();
    let before = ratio(&h);
    type_into(&mut h, "Ratio", "4:1:1", Key::Enter);
    assert_eq!(ratio(&h), before, "4:1:1 changed Ratio");
    type_into(&mut h, "Ratio", "8:1", Key::Enter);
    assert_eq!(ratio(&h), Some(8.0), "8:1 did not set Ratio");
}

/// The sampler's note and velocity parameters move in whole steps and read a note by name, so
/// they keep their readout and take no typed fraction.
#[test]
fn whole_number_parameters_take_no_fraction() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    app.run("mix.instrument", json!({"track": keys.0, "plugin": "sampler"})).unwrap();
    app.ui.plugin_windows = vec![(keys, soundcraft_mix::INSTRUMENT_SLOT)];
    let h = harness(app);
    for label in ["Root Note", "Lowest Key", "Highest Key", "Lowest Velocity", "Highest Velocity"] {
        assert!(h.query_by_role_and_label(Role::SpinButton, label).is_none(), "{label} has a value field that takes a fraction");
        let id = soundcraft_dsp::plugin_info("sampler").unwrap().params.iter().find(|p| p.name == label).unwrap().id;
        let ins = h.state().engine.session().track(keys).unwrap().instrument.clone().unwrap();
        let v = ins.params.get(id).copied().unwrap_or(0.0);
        assert_eq!(v, v.round(), "{label} holds {v}");
    }
    let root = h.state().engine.session().track(keys).unwrap().instrument.clone().unwrap();
    let n = root.params.get("root_note").copied().unwrap_or(60.0).round() as u8;
    let _ = h.get_by_label(&format!("{} ({n})", soundcraft_midi::note_name(n)));
}

#[test]
fn a_clicked_field_takes_typing_in_place_of_its_value() {
    let (mut h, kick) = kick_eq();
    // No select-all first: a click into the field selects its value, so typing replaces it rather than adding to it.
    h.get_by_role_and_label(Role::SpinButton, "Input").click();
    h.run_steps(2);
    h.event(Event::Text("-6".into()));
    h.run_steps(2);
    key(&mut h, Key::Enter);
    assert_eq!(value(&h, kick, "input_gain"), -6.0, "the typing was added to the old value");
}
