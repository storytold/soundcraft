use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, menus};

fn press(h: &mut Harness<'_, SoundApp>, pos: Pos2, pressed: bool) {
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

fn drag_right(h: &mut Harness<'_, SoundApp>, from: Pos2, distance: f32) {
    let to = from + vec2(distance, 0.0);
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    press(h, from, true);
    h.event(Event::PointerMoved(to));
    h.run_steps(2);
    press(h, to, false);
}

fn rtp_window() -> (Harness<'static, SoundApp>, soundcraft_model::TrackId) {
    rtp_window_at(50.0)
}

fn rtp_window_at(duration: f64) -> (Harness<'static, SoundApp>, soundcraft_model::TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.engine.execute("track.new", &json!({"kind": "instrument", "name": "Synth"})).unwrap();
    let t = app.engine.session().tracks.last().unwrap().id;
    app.engine.execute("event.midi_rtp", &json!({"track": t.0, "transpose": 7, "duration": duration})).unwrap();
    app.run("edit.select", json!({"tracks": [t.0], "exact": true})).unwrap();
    menus::invoke_menu(&mut app, "window.rtp", "Event > MIDI Real-Time Properties");
    let before = app.engine.revision;
    let h = harness(app);
    assert_eq!(h.state().engine.revision, before, "opening Real-Time Properties must not write a track");
    assert!(h.state().ui.show_rtp, "the window did not open");
    (h, t)
}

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
    h.run_steps(3);
    h
}

#[test]
fn space_after_scrubbing_a_midi_operations_number_plays() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    menus::invoke_menu(&mut app, "window.midi_ops", "Event > MIDI Operations");
    let mut h = harness(app);
    let from = h.get_by_role_and_label(Role::SpinButton, "Swing %").rect().center();
    drag_right(&mut h, from, 20.0);
    assert!(h.state().ops.quant_swing > 0.0, "dragging changes the number");
    h.key_press(egui::Key::Space);
    h.run_steps(2);
    assert!(h.state().is_playing());
}

#[test]
fn change_duration_uses_the_same_five_percent_arrow_step() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    menus::invoke_menu(&mut app, "window.midi_ops", "Event > MIDI Operations");
    app.ops.midi_op = "change duration".into();
    app.ops.duration_scale = 50.0;
    let mut h = harness(app);
    h.get_by_role_and_label(Role::Slider, "Length %").focus();
    h.run_steps(2);
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(2);
    assert_eq!(h.state().ops.duration_scale, 55.0);
}

#[test]
fn duration_arrows_move_in_five_percent_steps() {
    let (mut h, track) = rtp_window();
    h.state_mut().run("event.midi_rtp", json!({"track": track.0, "duration": 100.0})).unwrap();
    h.run_steps(3);
    let key = format!("rtp.{}.duration", track.0);
    h.get_by_role_and_label(Role::Slider, "Duration %").focus();
    h.run_steps(2);
    for (arrow, expected) in [(egui::Key::ArrowRight, 105.0), (egui::Key::ArrowLeft, 100.0)] {
        h.key_press(arrow);
        h.run_steps(2);
        assert_eq!(h.state().engine.session().edit.value(&key, 100.0), expected);
    }
}

#[test]
fn the_keyboard_moves_delay_and_velocity_one_unit_at_a_time() {
    let (mut h, track) = rtp_window();
    for (label, property) in [("Delay (ticks)", "delay"), ("Velocity +", "velocity")] {
        let key = format!("rtp.{}.{property}", track.0);
        h.get_by_role_and_label(Role::Slider, label).focus();
        h.run_steps(2);
        for step in [1, 2] {
            h.key_press(egui::Key::ArrowRight);
            h.run_steps(2);
            let value = h.state().engine.session().edit.value(&key, 0.0);
            assert_eq!(value, f64::from(step), "{label}");
        }
    }
}

/// #444: the MIDI Real-Time Properties window submitted all four properties from its form on any
/// change, so editing Velocity reset the target's Transpose, Duration and Delay to the form's
/// (stale) defaults — and the form never showed the target's own values.
#[test]
fn editing_rtp_velocity_leaves_the_other_properties_alone() {
    let (mut h, t) = rtp_window();
    let rtp = |h: &Harness<'_, SoundApp>, key: &str, d: f64| h.state().engine.session().edit.value(&format!("rtp.{}.{key}", t.0), d);

    // Drag the Velocity slider right: the velocity changes, the rest must stay as the track had it.
    let rect = h.get_by_role_and_label(Role::Slider, "Velocity +").rect();
    let from = rect.center();
    drag_right(&mut h, from, 30.0);
    assert!(rtp(&h, "velocity", 0.0) > 0.0, "the velocity drag did not reach the engine");
    assert_eq!(rtp(&h, "transpose", 0.0), 7.0, "editing Velocity reset Transpose");
    assert_eq!(rtp(&h, "duration", 100.0), 50.0, "editing Velocity reset Duration");
    assert_eq!(rtp(&h, "delay", 0.0), 0.0, "editing Velocity reset Delay");

    // The form shows the target track's values, not its defaults.
    assert_eq!(h.state().ops.rtp_transpose, 7, "the form did not show the track's Transpose");
    assert_eq!(h.state().ops.rtp_duration, 50.0, "the form did not show the track's Duration");

    h.key_press(egui::Key::Space);
    h.run_steps(2);
    assert!(h.state().is_playing(), "Space after dragging Velocity starts playback");
}

#[test]
fn opening_rtp_with_an_out_of_range_duration_leaves_the_track_untouched() {
    let (mut h, t) = rtp_window_at(800.);
    let before = h.state().engine.revision;
    h.run_steps(4);
    assert_eq!(h.state().ops.rtp_duration, 800.);
    assert_eq!(h.state().engine.session().edit.value(&format!("rtp.{}.duration", t.0), 0.0), 800.);
    assert_eq!(h.state().engine.revision, before);
}

#[test]
fn space_after_a_stationary_velocity_thumb_click_plays() {
    let (mut h, _) = rtp_window();
    let here = h.get_by_role_and_label(Role::Slider, "Velocity +").rect().center();
    let before = h.state().engine.revision;
    h.event(Event::PointerMoved(here));
    h.run_steps(1);
    press(&mut h, here, true);
    press(&mut h, here, false);
    assert_eq!(h.state().engine.revision, before);
    h.key_press(egui::Key::Space);
    h.run_steps(2);
    assert!(h.state().is_playing());
}

#[test]
fn scrolling_over_focused_velocity_controls_does_not_write_the_track() {
    let (mut h, _) = rtp_window();
    let before = h.state().engine.revision;
    for role in [Role::Slider, Role::SpinButton] {
        let control = h.get_by_role_and_label(role, "Velocity +");
        let here = control.rect().center();
        control.focus();
        h.run_steps(3);
        h.event(Event::PointerMoved(here));
        h.run_steps(1);
        h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0., 3.),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(3);
        assert_eq!(h.state().ops.rtp_velocity, 0);
        assert_eq!(h.state().engine.revision, before, "{role:?} wrote to the track while scrolling");
    }
}
