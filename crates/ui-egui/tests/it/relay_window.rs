//! RELAY's plugin window: every control works with the mouse and is one undo step, and it says what is missing.

use egui::{Event, Modifiers, PointerButton, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use serde_json::json;
use soundcraft_model::{Insert, TrackId};
use soundcraft_ui_egui::{Services, SoundApp};

fn harness() -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.run("mix.insert", json!({"track": kick.0, "slot": 0, "plugin": "relay"})).unwrap();
    app.ui.plugin_windows.push((kick, 0));
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    (h, kick)
}

fn relay(h: &Harness<'_, SoundApp>, t: TrackId) -> Insert {
    h.state().engine.session().track(t).unwrap().mixer.inserts[0].clone().unwrap()
}

/// A press and release of the mouse on the control called `name`, as a person does it.
fn click(h: &mut Harness<'_, SoundApp>, name: &str) {
    let pos = h.get_by_label(name).rect().center();
    h.event(Event::PointerMoved(pos));
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
}

#[test]
fn the_window_sets_the_unit_with_the_mouse() {
    let (mut h, kick) = harness();
    click(&mut h, "Phase Invert");
    assert_eq!(relay(&h, kick).params.get("invert"), Some(&1.0));
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert!(relay(&h, kick).params.get("invert").is_none_or(|v| *v == 0.0));

    click(&mut h, "Outboard unit");
    h.event(Event::Text("1176".into()));
    h.run_steps(3);
    assert_eq!(soundcraft_engine::cmd::relay::unit(&relay(&h, kick)).device, "1176");
    let _ = h.get_by_label("No audio device is open: RELAY needs one with inputs and outputs.");
    assert!(h.get_by_label("Measure the Round Trip").accesskit_node().is_disabled(), "nowhere to go yet");
}
