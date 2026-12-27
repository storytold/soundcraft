use egui::accesskit::Role;
use egui::{Event, Id, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_dsp::ParamInfo;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp};
use std::collections::BTreeMap;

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

fn hold(h: &mut Harness<'_, SoundApp>, modifiers: Modifiers) {
    h.event(Event::ModifiersChanged(modifiers));
    h.run_steps(1);
}

fn press(h: &mut Harness<'_, SoundApp>, pos: Pos2, pressed: bool, modifiers: Modifiers) {
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers });
    h.run_steps(1);
}

fn move_to(h: &mut Harness<'_, SoundApp>, pos: Pos2) {
    h.event(Event::PointerMoved(pos));
    h.run_steps(1);
}

/// Presses at `at` with Alt held, moves `dx` points right in six steps, and releases; `dx` of 0
/// is an Alt-click.
fn alt_press(h: &mut Harness<'_, SoundApp>, at: Pos2, dx: f32) {
    hold(h, Modifiers::ALT);
    move_to(h, at);
    press(h, at, true, Modifiers::ALT);
    for i in 1..=6 {
        if dx != 0.0 {
            move_to(h, at + vec2(dx * i as f32 / 6.0, 0.0));
        }
    }
    press(h, at + vec2(dx, 0.0), false, Modifiers::ALT);
    hold(h, Modifiers::NONE);
    h.run_steps(2);
}

/// A point near the left end of `rail`, where a plain click would set a value far from the
/// parameter's default.
fn near_left(rail: Rect) -> Pos2 {
    rail.left_center() + vec2(3.0, 0.0)
}

/// The rails of the unlabeled sliders inside the window with id `window`, top to bottom.
fn window_sliders(h: &Harness<'_, SoundApp>, window: Id) -> Vec<Rect> {
    let area = h.ctx.memory(|m| m.area_rect(window)).unwrap();
    let mut rails: Vec<Rect> = h.query_all_by_role(Role::Slider).map(|n| n.rect()).filter(|r| area.contains_rect(*r)).collect();
    rails.sort_by(|a, b| a.top().total_cmp(&b.top()));
    rails
}

fn param(plugin: &str, id: &str) -> &'static ParamInfo {
    soundcraft_dsp::plugin_info(plugin).unwrap().params.iter().find(|p| p.id == id).unwrap()
}

fn insert_param(h: &Harness<'_, SoundApp>, track: TrackId, slot: usize, p: &ParamInfo) -> f32 {
    let tr = h.state().engine.session().track(track).unwrap();
    let ins = if slot == soundcraft_mix::INSTRUMENT_SLOT { tr.instrument.as_ref() } else { tr.mixer.inserts[slot].as_ref() };
    ins.unwrap().params.get(p.id).copied().unwrap_or(p.default)
}

/// The center of the value box on the same row as `rail`, to the rail's right.
fn value_box(h: &Harness<'_, SoundApp>, rail: Rect) -> Pos2 {
    h.query_all_by_role(Role::SpinButton)
        .map(|n| n.rect())
        .find(|r| r.left() > rail.right() && (r.center().y - rail.center().y).abs() < 4.0)
        .unwrap()
        .center()
}

/// A plain click at `at`, which sets a value from the pointer.
fn plain_click(h: &mut Harness<'_, SoundApp>, at: Pos2) {
    move_to(h, at);
    press(h, at, true, Modifiers::NONE);
    press(h, at, false, Modifiers::NONE);
}

fn undo_steps(h: &Harness<'_, SoundApp>) -> usize {
    h.state().engine.undo_history().len()
}

/// Kick's EQ 7-Band window, with Input at 6 dB and Low Cut Slope on its last choice.
fn kick_eq() -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let slope = param("eq_7band", "hpf_slope");
    app.run("mix.insert_param", json!({"track": kick.0, "slot": 0, "param": "input_gain", "value": 6.0})).unwrap();
    app.run("mix.insert_param", json!({"track": kick.0, "slot": 0, "param": "hpf_slope", "value": slope.max})).unwrap();
    app.engine.end_merge();
    app.ui.plugin_windows = vec![(kick, 0)];
    (harness(app), kick)
}

#[test]
fn alt_click_returns_a_plugin_window_slider_to_its_default_in_one_undo_step() {
    let (mut h, kick) = kick_eq();
    let input = param("eq_7band", "input_gain");
    assert_ne!(input.default, 6.0);
    let rail = window_sliders(&h, Id::unique(("plugin", kick.0, 0usize)))[0];
    let steps = undo_steps(&h);
    alt_press(&mut h, near_left(rail), 0.0);
    assert_eq!(insert_param(&h, kick, 0, input), input.default, "Alt-click did not return Input to its default");
    assert_eq!(undo_steps(&h), steps + 1, "Alt-click is not one undo step");
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(insert_param(&h, kick, 0, input), 6.0, "Undo did not bring Input back");
}

#[test]
fn alt_drag_leaves_a_plugin_window_slider_where_it_is() {
    let (mut h, kick) = kick_eq();
    let input = param("eq_7band", "input_gain");
    let rail = window_sliders(&h, Id::unique(("plugin", kick.0, 0usize)))[0];
    let steps = undo_steps(&h);
    alt_press(&mut h, near_left(rail), 40.0);
    assert_eq!(insert_param(&h, kick, 0, input), 6.0, "an Alt-drag moved Input");
    assert_eq!(undo_steps(&h), steps, "an Alt-drag added an undo step");
}

#[test]
fn alt_click_returns_a_plugin_window_choice_to_its_default_without_opening_the_list() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let kind = param("eq_1band", "type");
    app.run("mix.insert", json!({"track": kick.0, "slot": 4, "plugin": "eq_1band"})).unwrap();
    app.run("mix.insert_param", json!({"track": kick.0, "slot": 4, "param": "type", "value": kind.max})).unwrap();
    app.engine.end_merge();
    app.ui.plugin_windows = vec![(kick, 4)];
    let mut h = harness(app);
    assert_ne!(kind.default, kind.max);
    let combo = h.get_by_role_and_label(Role::ComboBox, "Type").rect();
    let steps = undo_steps(&h);
    alt_press(&mut h, combo.center(), 0.0);
    assert_eq!(insert_param(&h, kick, 4, kind), kind.default, "Alt-click did not return Type to its default");
    assert!(!egui::Popup::is_any_open(&h.ctx), "Alt-click opened the list");
    assert_eq!(undo_steps(&h), steps + 1, "Alt-click is not one undo step");
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(insert_param(&h, kick, 4, kind), kind.max, "Undo did not bring Type back");
}

#[test]
fn alt_click_returns_an_eq_slope_to_its_default() {
    let (mut h, kick) = kick_eq();
    let slope = param("eq_7band", "hpf_slope");
    assert_ne!(slope.default, slope.max);
    let steepest = h.get_by_role_and_label(Role::RadioButton, "24 dB/oct, Low Cut Slope").rect();
    let steps = undo_steps(&h);
    alt_press(&mut h, steepest.center(), 0.0);
    assert_eq!(insert_param(&h, kick, 0, slope), slope.default, "Alt-click did not return the slope to its default");
    assert_eq!(undo_steps(&h), steps + 1, "Alt-click is not one undo step");
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(insert_param(&h, kick, 0, slope), slope.max, "Undo did not bring the slope back");
}

#[test]
fn alt_pressed_during_a_drag_holds_the_value_and_the_drag_goes_on_from_there() {
    let (mut h, kick) = kick_eq();
    let input = param("eq_7band", "input_gain");
    let from = window_sliders(&h, Id::unique(("plugin", kick.0, 0usize)))[0].center();
    move_to(&mut h, from);
    press(&mut h, from, true, Modifiers::NONE);
    let pressed = insert_param(&h, kick, 0, input);
    move_to(&mut h, from + vec2(10.0, 0.0));
    let before = insert_param(&h, kick, 0, input);
    assert!(before > pressed, "a plain drag did not move Input");
    hold(&mut h, Modifiers::ALT);
    assert_eq!(insert_param(&h, kick, 0, input), before, "pressing Alt moved Input");
    for i in 1..=6 {
        move_to(&mut h, from + vec2(10.0 + 5.0 * i as f32, 0.0));
    }
    assert_eq!(insert_param(&h, kick, 0, input), before, "a drag with Alt held moved Input");
    hold(&mut h, Modifiers::NONE);
    assert_eq!(insert_param(&h, kick, 0, input), before, "releasing Alt moved Input to the pointer");
    move_to(&mut h, from + vec2(50.0, 0.0));
    let moved = insert_param(&h, kick, 0, input) - before;
    press(&mut h, from + vec2(50.0, 0.0), false, Modifiers::NONE);
    let ratio = moved / (before - pressed);
    assert!((0.8..=1.2).contains(&ratio), "10 points after Alt moved Input {moved}, 10 points before it {}", before - pressed);
}

/// Kick's compressor window, with Attack away from its default.
fn kick_compressor_attack() -> (Harness<'static, SoundApp>, TrackId, f32) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let attack = param("compressor", "attack");
    let away = (attack.default * 2.0).min(attack.max);
    assert_ne!(away, attack.default);
    assert!(attack.taper == soundcraft_dsp::Taper::Log, "Attack is no longer a log-taper parameter");
    app.run("mix.insert_param", json!({"track": kick.0, "slot": 1, "param": "attack", "value": away})).unwrap();
    app.engine.end_merge();
    app.ui.plugin_windows = vec![(kick, 1)];
    (harness(app), kick, away)
}

fn compressor_attack_rail(h: &Harness<'_, SoundApp>, kick: TrackId) -> Rect {
    let params = soundcraft_dsp::plugin_info("compressor").unwrap().params;
    let index = params.iter().filter(|p| p.choices.is_empty()).position(|p| p.id == "attack").unwrap();
    window_sliders(h, Id::unique(("plugin", kick.0, 1usize)))[index]
}

#[test]
fn alt_click_returns_a_log_taper_slider_to_its_default() {
    let (mut h, kick, _) = kick_compressor_attack();
    let attack = param("compressor", "attack");
    let rail = compressor_attack_rail(&h, kick);
    alt_press(&mut h, near_left(rail), 0.0);
    assert_eq!(insert_param(&h, kick, 1, attack), attack.default, "Alt-click did not return Attack to its default");
}

#[test]
fn alt_drag_leaves_a_log_taper_slider_where_it_is() {
    let (mut h, kick, away) = kick_compressor_attack();
    let attack = param("compressor", "attack");
    let rail = compressor_attack_rail(&h, kick);
    let steps = undo_steps(&h);
    alt_press(&mut h, near_left(rail), 40.0);
    assert_eq!(insert_param(&h, kick, 1, attack), away, "an Alt-drag moved Attack");
    assert_eq!(undo_steps(&h), steps, "an Alt-drag added an undo step");
}

#[test]
fn alt_click_returns_a_whole_number_slider_to_its_default() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    app.run("mix.instrument", json!({"track": keys.0, "plugin": "sampler"})).unwrap();
    app.run("mix.instrument_param", json!({"track": keys.0, "param": "root_note", "value": 72.0})).unwrap();
    app.engine.end_merge();
    app.ui.plugin_windows = vec![(keys, soundcraft_mix::INSTRUMENT_SLOT)];
    let mut h = harness(app);
    let root = param("sampler", "root_note");
    assert_ne!(root.default, 72.0);
    let rail = window_sliders(&h, Id::unique(("plugin", keys.0, soundcraft_mix::INSTRUMENT_SLOT)))[0];
    let steps = undo_steps(&h);
    alt_press(&mut h, near_left(rail), 0.0);
    let v = insert_param(&h, keys, soundcraft_mix::INSTRUMENT_SLOT, root);
    assert_eq!(v, root.default, "Alt-click did not return Root Note to its default");
    assert_eq!(v.fract(), 0.0, "Root Note is not a whole number after an Alt-click");
    assert_eq!(undo_steps(&h), steps + 1, "Alt-click is not one undo step");
}

#[test]
fn alt_click_returns_clip_effects_sliders_and_value_boxes_to_their_defaults() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let s = app.engine.session();
    let clip = s.track_by_name("Kick").unwrap().clips().iter().find(|c| c.is_audio()).unwrap().id;
    app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
    app.run("clip.effects_set", json!({"clips": [clip.0], "params": {"eq.input_gain": 6.0, "comp.threshold": -6.0}})).unwrap();
    app.engine.end_merge();
    app.ui.show_clip_effects = true;
    let mut h = harness(app);
    for (label, key, p, on_box) in
        [("Input", "eq.input_gain", param("eq_7band", "input_gain"), false), ("Threshold", "comp.threshold", param("compressor", "threshold"), true)]
    {
        let key = format!("clip_fx.{}.{key}", clip.0);
        let read = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.values.get(&key).copied();
        assert_ne!(read(&h), Some(f64::from(p.default)));
        let rail = h.get_by_role_and_label(Role::Slider, label).rect();
        let at = if on_box { value_box(&h, rail) } else { near_left(rail) };
        // A plain click on the value box gives it the keyboard focus for typing.
        let focus = h.ctx.memory(|m| m.focused());
        let steps = undo_steps(&h);
        alt_press(&mut h, at, 0.0);
        assert_eq!(read(&h), Some(f64::from(p.default)), "Alt-click did not return {label} to its default");
        assert_eq!(undo_steps(&h), steps + 1, "Alt-click on {label} is not one undo step");
        assert_eq!(h.ctx.memory(|m| m.focused()), focus, "Alt-click opened {label}'s value box for typing");
    }
}

/// An Alt-click on a clip effects value box that is open for typing is an undo step of its own:
/// one undo brings back the typed value, not the value from before the typing.
#[test]
fn alt_click_after_typing_in_a_clip_effects_value_box_is_its_own_undo_step() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let s = app.engine.session();
    let clip = s.track_by_name("Kick").unwrap().clips().iter().find(|c| c.is_audio()).unwrap().id;
    app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
    app.run("clip.effects_set", json!({"clips": [clip.0], "params": {"comp.threshold": -6.0}})).unwrap();
    app.engine.end_merge();
    app.ui.show_clip_effects = true;
    let mut h = harness(app);
    let p = param("compressor", "threshold");
    let key = format!("clip_fx.{}.comp.threshold", clip.0);
    let read = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.values.get(&key).copied();
    let rail = h.get_by_role_and_label(Role::Slider, "Threshold").rect();
    let at = h
        .query_all_by_role(Role::SpinButton)
        .map(|n| n.rect())
        .find(|r| r.left() > rail.right() && (r.center().y - rail.center().y).abs() < 4.0)
        .unwrap()
        .center();
    move_to(&mut h, at);
    press(&mut h, at, true, Modifiers::NONE);
    press(&mut h, at, false, Modifiers::NONE);
    h.run_steps(2);
    assert!(h.ctx.egui_wants_keyboard_input(), "a plain click did not open Threshold's value box for typing");
    let steps = undo_steps(&h);
    h.event(Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
    h.event(Event::Text("-12".into()));
    h.run_steps(2);
    assert_eq!(read(&h), Some(-12.0), "typing did not set Threshold");
    alt_press(&mut h, at, 0.0);
    assert_eq!(read(&h), Some(f64::from(p.default)), "Alt-click did not return Threshold to its default");
    assert_eq!(undo_steps(&h), steps + 2, "the typed value and the Alt-click are not two undo steps");
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(read(&h), Some(-12.0), "Undo did not bring back the typed value");
}

/// The gain's value box behaves as the parameters' value boxes do: one undo after an Alt-click
/// brings back the typed gain.
#[test]
fn alt_click_after_typing_in_the_clip_effects_gain_box_is_its_own_undo_step() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let clip = app.engine.session().track_by_name("Kick").unwrap().clips().iter().find(|c| c.is_audio()).unwrap().id;
    app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
    app.run("clip.effects_set", json!({"clips": [clip.0], "params": {"gain": 6.0}})).unwrap();
    app.engine.end_merge();
    app.ui.show_clip_effects = true;
    let mut h = harness(app);
    let key = format!("clip_fx.{}.gain", clip.0);
    let read = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.values.get(&key).copied();
    let input = h.get_by_role_and_label(Role::Slider, "Input").rect();
    move_to(&mut h, input.center());
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -2000.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(30);
    let rail = h.get_by_role_and_label(Role::Slider, "Clip effects gain (dB)").rect();
    let at = h
        .query_all_by_role(Role::SpinButton)
        .map(|n| n.rect())
        .find(|r| r.left() > rail.right() && (r.center().y - rail.center().y).abs() < 4.0)
        .unwrap()
        .center();
    move_to(&mut h, at);
    press(&mut h, at, true, Modifiers::NONE);
    press(&mut h, at, false, Modifiers::NONE);
    h.run_steps(2);
    assert!(h.ctx.egui_wants_keyboard_input(), "a plain click did not open the gain's value box for typing");
    let steps = undo_steps(&h);
    h.event(Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
    h.event(Event::Text("-12".into()));
    h.run_steps(2);
    assert_eq!(read(&h), Some(-12.0), "typing did not set the gain");
    alt_press(&mut h, at, 0.0);
    assert_eq!(read(&h), Some(0.0), "Alt-click did not return the gain to 0 dB");
    assert_eq!(undo_steps(&h), steps + 2, "the typed value and the Alt-click are not two undo steps");
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(read(&h), Some(-12.0), "Undo did not bring back the typed gain");
}

/// The Clip Effects window on Kick's audio clip, and the key of the clip's Threshold in the session.
fn kick_clip_effects() -> (Harness<'static, SoundApp>, String) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let clip = app.engine.session().track_by_name("Kick").unwrap().clips().iter().find(|c| c.is_audio()).unwrap().id;
    app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
    app.ui.show_clip_effects = true;
    (harness(app), format!("clip_fx.{}.comp.threshold", clip.0))
}

fn stored(h: &Harness<'_, SoundApp>, key: &str) -> Option<f64> {
    h.state().engine.session().edit.values.get(key).copied()
}

fn undo(h: &mut Harness<'_, SoundApp>) {
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
}

/// A drag along `rail`, `from` and `to` as parts of its length.
fn drag_along(h: &mut Harness<'_, SoundApp>, rail: Rect, from: f32, to: f32) {
    let at = |along: f32| pos2(egui::lerp(rail.x_range(), along), rail.center().y);
    move_to(h, at(from));
    press(h, at(from), true, Modifiers::NONE);
    for k in 1..=4u8 {
        move_to(h, at(egui::lerp(from..=to, f32::from(k) / 4.0)));
    }
    press(h, at(to), false, Modifiers::NONE);
    h.run_steps(2);
}

/// A drag is no click, so a value box that is open for typing keeps the keyboard while a slider of the window is dragged.
#[test]
fn each_drag_of_a_clip_effects_slider_is_an_undo_step_while_a_value_box_is_open() {
    let (mut h, key) = kick_clip_effects();
    let [input, threshold] = ["Input", "Threshold"].map(|name| h.get_by_role_and_label(Role::Slider, name).rect());
    let open = value_box(&h, input);
    plain_click(&mut h, open);
    let steps = undo_steps(&h);
    let values = [0.8, 0.5].map(|from| {
        drag_along(&mut h, threshold, from, from - 0.2);
        stored(&h, &key)
    });
    assert!(h.query_by(|n| n.is_focused()).is_some_and(|n| n.rect().contains(open)), "the value box is still open");
    assert!(values[1] < values[0], "{values:?}");
    assert_eq!(undo_steps(&h), steps + 2, "each drag is an undo step");
    undo(&mut h);
    assert_eq!(stored(&h, &key), values[0]);
}

#[test]
fn a_drag_of_the_slider_whose_value_was_just_typed_is_an_undo_step_of_its_own() {
    let (mut h, key) = kick_clip_effects();
    let rail = h.get_by_role_and_label(Role::Slider, "Threshold").rect();
    let open = value_box(&h, rail);
    plain_click(&mut h, open);
    h.event(Event::Text("-12".into()));
    h.run_steps(2);
    assert_eq!(stored(&h, &key), Some(-12.0));
    drag_along(&mut h, rail, 0.3, 0.2);
    assert_ne!(stored(&h, &key), Some(-12.0));
    undo(&mut h);
    assert_eq!(stored(&h, &key), Some(-12.0));
}

/// A slider reached with Tab has the keyboard itself, also while it is dragged.
#[test]
fn each_drag_of_a_clip_effects_slider_that_has_the_keyboard_is_an_undo_step() {
    let (mut h, key) = kick_clip_effects();
    let slider = h.get_by_role_and_label(Role::Slider, "Threshold");
    let rail = slider.rect();
    slider.focus();
    h.run_steps(2);
    let steps = undo_steps(&h);
    let values = [0.8, 0.5].map(|from| {
        drag_along(&mut h, rail, from, from - 0.2);
        assert!(h.get_by_role_and_label(Role::Slider, "Threshold").is_focused());
        stored(&h, &key)
    });
    assert_eq!(undo_steps(&h), steps + 2, "each drag is an undo step");
    undo(&mut h);
    assert_eq!(stored(&h, &key), values[0]);
}

#[test]
fn an_arrow_key_after_a_drag_is_an_undo_step_of_its_own() {
    let (mut h, key) = kick_clip_effects();
    let slider = h.get_by_role_and_label(Role::Slider, "Threshold");
    let rail = slider.rect();
    slider.focus();
    h.run_steps(2);
    drag_along(&mut h, rail, 0.8, 0.6);
    let dragged = stored(&h, &key);
    h.key_press(egui::Key::ArrowLeft);
    h.run_steps(2);
    assert_ne!(stored(&h, &key), dragged);
    undo(&mut h);
    assert_eq!(stored(&h, &key), dragged);
}

#[test]
fn a_drag_with_a_value_box_open_during_an_automation_pass_joins_its_undo_step() {
    let (mut h, key) = kick_clip_effects();
    h.state_mut().run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": "write"})).unwrap();
    let [input, threshold] = ["Input", "Threshold"].map(|name| h.get_by_role_and_label(Role::Slider, name).rect());
    let open = value_box(&h, input);
    plain_click(&mut h, open);
    let (steps, before) = (undo_steps(&h), stored(&h, &key));
    h.state_mut().run("transport.play", json!({})).unwrap();
    h.run_steps(10);
    assert_eq!(undo_steps(&h), steps + 1, "the pass writes automation");
    drag_along(&mut h, threshold, 0.8, 0.6);
    assert_ne!(stored(&h, &key), before);
    h.run_steps(10);
    h.state_mut().run("transport.stop", json!({})).unwrap();
    h.run_steps(4);
    assert_eq!(undo_steps(&h), steps + 1);
}

#[test]
fn a_value_typed_in_a_clip_effects_box_is_one_undo_step_also_with_digits_selected_with_the_mouse() {
    let (mut h, key) = kick_clip_effects();
    let rail = h.get_by_role_and_label(Role::Slider, "Threshold").rect();
    let open = value_box(&h, rail);
    let before = stored(&h, &key);
    plain_click(&mut h, open);
    h.event(Event::Text("-12".into()));
    h.run_steps(2);
    assert_eq!(stored(&h, &key), Some(-12.0));
    let field = h.query_all_by_role(Role::SpinButton).map(|n| n.rect()).find(|r| r.contains(open)).unwrap();
    let (from, to) = (field.right_center() - vec2(2.0, 0.0), field.left_center() + vec2(2.0, 0.0));
    move_to(&mut h, from);
    press(&mut h, from, true, Modifiers::NONE);
    for k in 1..=4u8 {
        move_to(&mut h, from.lerp(to, f32::from(k) / 4.0));
    }
    press(&mut h, to, false, Modifiers::NONE);
    h.event(Event::Text("-9".into()));
    h.run_steps(2);
    assert_eq!(stored(&h, &key), Some(-9.0), "the text that was selected is replaced");
    undo(&mut h);
    assert_eq!(stored(&h, &key), before);
}

/// A fast click presses and lets go within one frame.
#[test]
fn a_value_typed_in_a_clip_effects_box_is_one_undo_step_also_with_a_fast_click_in_it() {
    let (mut h, key) = kick_clip_effects();
    let rail = h.get_by_role_and_label(Role::Slider, "Threshold").rect();
    let open = value_box(&h, rail);
    let before = stored(&h, &key);
    plain_click(&mut h, open);
    h.event(Event::Text("-1".into()));
    h.run_steps(2);
    let button = |pressed| Event::PointerButton { pos: open, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([button(true), button(false)]);
    h.run_steps(1);
    h.key_press(egui::Key::End);
    h.event(Event::Text("2".into()));
    h.run_steps(2);
    assert_eq!(stored(&h, &key), Some(-12.0));
    undo(&mut h);
    assert_eq!(stored(&h, &key), before);
}

#[test]
fn a_drag_of_a_clip_effects_slider_is_one_undo_step_also_with_another_button_pressed_during_it() {
    let (mut h, key) = kick_clip_effects();
    let rail = h.get_by_role_and_label(Role::Slider, "Threshold").rect();
    let before = stored(&h, &key);
    let at = |x: f32| rail.left_center() + vec2(x, 0.0);
    let secondary = |pressed| Event::PointerButton { pos: at(40.0), button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    move_to(&mut h, at(20.0));
    press(&mut h, at(20.0), true, Modifiers::NONE);
    move_to(&mut h, at(40.0));
    let halfway = stored(&h, &key);
    h.event(secondary(true));
    move_to(&mut h, at(60.0));
    assert!(halfway != before && stored(&h, &key) != halfway, "the drag goes on");
    press(&mut h, at(60.0), false, Modifiers::NONE);
    h.event(secondary(false));
    h.run_steps(2);
    undo(&mut h);
    assert_eq!(stored(&h, &key), before);
}

/// A slow frame can hold the release of one drag and the press of the next.
#[test]
fn a_drag_that_begins_in_the_frame_the_last_one_ended_is_an_undo_step_of_its_own() {
    let (mut h, key) = kick_clip_effects();
    let rail = h.get_by_role_and_label(Role::Slider, "Threshold").rect();
    let at = |x: f32| rail.left_center() + vec2(x, 0.0);
    let button = |pressed| Event::PointerButton { pos: at(40.0), button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let steps = undo_steps(&h);
    move_to(&mut h, at(20.0));
    press(&mut h, at(20.0), true, Modifiers::NONE);
    move_to(&mut h, at(40.0));
    let first = stored(&h, &key);
    h.input_mut().events.extend([button(false), button(true)]);
    h.run_steps(1);
    move_to(&mut h, at(60.0));
    press(&mut h, at(60.0), false, Modifiers::NONE);
    h.run_steps(2);
    assert_ne!(stored(&h, &key), first);
    assert_eq!(undo_steps(&h), steps + 2, "each drag is an undo step");
    undo(&mut h);
    assert_eq!(stored(&h, &key), first);
}

#[test]
fn typing_after_a_press_in_the_box_in_the_frame_a_drag_ended_is_an_undo_step_of_its_own() {
    let (mut h, key) = kick_clip_effects();
    let rail = h.get_by_role_and_label(Role::Slider, "Threshold").rect();
    let open = value_box(&h, rail);
    plain_click(&mut h, open);
    let at = rail.left_center() + vec2(20.0, 0.0);
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let end = at + vec2(20.0, 0.0);
    move_to(&mut h, at);
    press(&mut h, at, true, Modifiers::NONE);
    move_to(&mut h, end);
    let dragged = stored(&h, &key);
    h.input_mut().events.extend([button(end, false), Event::PointerMoved(open), button(open, true)]);
    h.run_steps(1);
    press(&mut h, open, false, Modifiers::NONE);
    h.event(Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
    h.event(Event::Text("-7".into()));
    h.run_steps(2);
    assert_eq!(stored(&h, &key), Some(-7.0));
    undo(&mut h);
    assert_eq!(stored(&h, &key), dragged);
}

/// A slow frame can hold the release of a drag and the text typed after it.
#[test]
fn text_typed_in_the_frame_a_drag_ended_is_an_undo_step_with_what_is_typed_next() {
    for (open_name, param) in [("Threshold", "comp.threshold"), ("Input", "eq.input_gain")] {
        let (mut h, key) = kick_clip_effects();
        let typed_key = key.replace("comp.threshold", param);
        let [rail, open_rail] = ["Threshold", open_name].map(|name| h.get_by_role_and_label(Role::Slider, name).rect());
        let open = value_box(&h, open_rail);
        plain_click(&mut h, open);
        let steps = undo_steps(&h);
        let at = |x: f32| rail.left_center() + vec2(x, 0.0);
        move_to(&mut h, at(20.0));
        press(&mut h, at(20.0), true, Modifiers::NONE);
        move_to(&mut h, at(40.0));
        let (dragged, before) = (stored(&h, &key), stored(&h, &typed_key));
        h.input_mut().events.extend([
            Event::PointerButton { pos: at(40.0), button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
            Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND },
            Event::Text("-1".into()),
        ]);
        h.run_steps(2);
        h.key_press(egui::Key::End);
        h.event(Event::Text("2".into()));
        h.run_steps(2);
        assert_eq!(stored(&h, &typed_key), Some(-12.0), "{open_name}");
        assert_eq!(undo_steps(&h), steps + 2, "{open_name}: the drag, and what was typed");
        undo(&mut h);
        assert_eq!((stored(&h, &key), stored(&h, &typed_key)), (dragged, before), "{open_name}");
    }
}

/// An Alt-click on a clip effects slider during an automation pass joins the pass's undo step:
/// the automation written before and after the reset, and the reset, undo together.
#[test]
fn alt_click_on_a_clip_effects_slider_during_an_automation_pass_keeps_the_pass_one_undo_step() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let s = app.engine.session();
    let clip = s.track_by_name("Kick").unwrap().clips().iter().find(|c| c.is_audio()).unwrap().id;
    app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
    app.run("clip.effects_set", json!({"clips": [clip.0], "params": {"eq.input_gain": 6.0}})).unwrap();
    app.engine.end_merge();
    app.run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": "write"})).unwrap();
    app.ui.show_clip_effects = true;
    let mut h = harness(app);
    let p = param("eq_7band", "input_gain");
    let key = format!("clip_fx.{}.eq.input_gain", clip.0);
    let rail = h.get_by_role_and_label(Role::Slider, "Input").rect();
    let steps = undo_steps(&h);
    h.state_mut().run("transport.play", json!({})).unwrap();
    h.run_steps(10);
    assert_eq!(undo_steps(&h), steps + 1, "the pass did not write automation");
    alt_press(&mut h, near_left(rail), 0.0);
    assert_eq!(h.state().engine.session().edit.values.get(&key).copied(), Some(f64::from(p.default)), "Alt-click did not reset Input");
    h.run_steps(10);
    h.state_mut().run("transport.stop", json!({})).unwrap();
    h.run_steps(4);
    assert_eq!(undo_steps(&h), steps + 1, "the Alt-click split the automation pass into two undo steps");
}

/// A parameter with choices shows them by name, and the one picked is what Render gets.
#[test]
fn the_audiosuite_window_names_a_parameters_choices() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.audiosuite = Some("guitar_amp".into());
    let mut h = harness(app);
    h.get_by_role_and_label(Role::RadioButton, "Lead").click();
    h.run_steps(2);
    let params: BTreeMap<String, f32> = h.ctx.data(|d| d.get_temp(Id::unique(("as_params", "guitar_amp".to_string())))).unwrap_or_default();
    let lead = param("guitar_amp", "voice").choices.iter().position(|c| *c == "Lead").unwrap();
    assert_eq!(params["voice"], lead as f32);
}

/// The two shelves and the two cuts of the EQ have the same choices.
#[test]
fn an_audiosuite_choice_is_in_a_group_named_after_its_parameter() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.audiosuite = Some("eq_7band".into());
    let h = harness(app);
    for id in ["low_shelf_type", "high_shelf_type"] {
        let p = param("eq_7band", id);
        let group = h.get_by_role_and_label(Role::RadioGroup, p.name);
        for choice in p.choices {
            group.get_by_role_and_label(Role::RadioButton, choice);
        }
    }
}

#[test]
fn an_audiosuite_choice_resets_with_alt_click() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.audiosuite = Some("guitar_amp".into());
    let mut h = harness(app);
    let voice = |h: &Harness<'_, SoundApp>| -> f32 {
        let params: BTreeMap<String, f32> = h.ctx.data(|d| d.get_temp(Id::unique(("as_params", "guitar_amp".to_string())))).unwrap_or_default();
        params["voice"]
    };
    let default = param("guitar_amp", "voice").default;
    let lead = h.get_by_role_and_label(Role::RadioButton, "Lead").rect().center();
    h.get_by_role_and_label(Role::RadioButton, "Lead").click();
    h.run_steps(2);
    assert_ne!(voice(&h), default);
    alt_press(&mut h, lead, 0.0);
    assert_eq!(voice(&h), default);
}

/// Many choices go on to the next line instead of out of the window.
#[test]
fn every_choice_of_an_audiosuite_parameter_is_inside_a_narrow_window() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.audiosuite = Some("auto_pan".into());
    let mut h = harness(app);
    h.set_size(vec2(480.0, 900.0));
    h.run_steps(4);
    let screen = h.ctx.content_rect();
    let param = soundcraft_dsp::plugin_info("auto_pan").unwrap().params.iter().max_by_key(|p| p.choices.len()).unwrap();
    for name in param.choices {
        let r = h.get_by_role_and_label(Role::RadioButton, name).rect();
        assert!(screen.contains_rect(r), "{name}: {r:?} in {screen:?}");
    }
}

#[test]
fn fallback_audiosuite_sliders_reset_with_alt_click() {
    for (process, label, id, default) in [
        ("normalize", "Peak dB", "target_db", -0.1f32),
        ("time_stretch", "Length ratio", "ratio", 1.0),
        ("pitch_shift", "Semitones", "semitones", 0.0),
    ] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.ui.audiosuite = Some(process.into());
        let mut h = harness(app);
        let read = |h: &Harness<'_, SoundApp>| -> BTreeMap<String, f32> {
            h.ctx.data(|d| d.get_temp(Id::unique(("as_params", process.to_string())))).unwrap_or_default()
        };
        let rail = h.get_by_role_and_label(Role::Slider, label).rect();
        move_to(&mut h, near_left(rail));
        press(&mut h, near_left(rail), true, Modifiers::NONE);
        press(&mut h, near_left(rail), false, Modifiers::NONE);
        assert_ne!(read(&h)[id], default, "{process}: plain click did not move the value");
        alt_press(&mut h, near_left(rail), 0.0);
        assert_eq!(read(&h)[id], default, "{process}: Alt-click did not restore the default");
        plain_click(&mut h, near_left(rail));
        assert_ne!(read(&h)[id], default, "{process}: plain click did not move the value");
        let focus = h.ctx.memory(|m| m.focused());
        let at = value_box(&h, rail);
        alt_press(&mut h, at, 0.0);
        assert_eq!(read(&h)[id], default, "{process}: Alt-click on the value box did not restore the default");
        assert_eq!(h.ctx.memory(|m| m.focused()), focus, "{process}: Alt-click opened the value box for typing");
    }
}

#[test]
fn alt_click_returns_audiosuite_parameter_sliders_to_their_defaults() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.audiosuite = Some("compressor".into());
    let mut h = harness(app);
    let read = |h: &Harness<'_, SoundApp>| -> BTreeMap<String, f32> {
        h.ctx.data(|d| d.get_temp(Id::unique(("as_params", "compressor".to_string())))).unwrap_or_default()
    };
    let threshold = param("compressor", "threshold");
    let rail = h.get_by_role_and_label(Role::Slider, "Threshold").rect();
    move_to(&mut h, near_left(rail));
    press(&mut h, near_left(rail), true, Modifiers::NONE);
    press(&mut h, near_left(rail), false, Modifiers::NONE);
    assert_ne!(read(&h)["threshold"], threshold.default, "a plain click did not move Threshold");
    alt_press(&mut h, near_left(rail), 0.0);
    assert_eq!(read(&h)["threshold"], threshold.default, "Alt-click did not return Threshold to its default");
    plain_click(&mut h, near_left(rail));
    assert_ne!(read(&h)["threshold"], threshold.default, "a plain click did not move Threshold");
    let focus = h.ctx.memory(|m| m.focused());
    let at = value_box(&h, rail);
    alt_press(&mut h, at, 0.0);
    assert_eq!(read(&h)["threshold"], threshold.default, "Alt-click on the value box did not return Threshold to its default");
    assert_eq!(h.ctx.memory(|m| m.focused()), focus, "Alt-click opened Threshold's value box for typing");
}

#[test]
fn clip_effects_gain_resets_with_alt_click_and_undo_restores_the_value() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let clip = app.engine.session().track_by_name("Kick").unwrap().clips().iter().find(|c| c.is_audio()).unwrap().id;
    app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
    app.run("clip.effects_set", json!({"clips": [clip.0], "params": {"gain": 6.0}})).unwrap();
    app.engine.end_merge();
    app.ui.show_clip_effects = true;
    let mut h = harness(app);
    let key = format!("clip_fx.{}.gain", clip.0);
    let input = h.get_by_role_and_label(Role::Slider, "Input").rect();
    move_to(&mut h, input.center());
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -2000.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(30);
    let rail = h.get_by_role_and_label(Role::Slider, "Clip effects gain (dB)").rect();
    let steps = undo_steps(&h);
    alt_press(&mut h, near_left(rail), 0.0);
    assert_eq!(h.state().engine.session().edit.values.get(&key), Some(&0.0));
    assert_eq!(undo_steps(&h), steps + 1);
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(h.state().engine.session().edit.values.get(&key), Some(&6.0));
}
