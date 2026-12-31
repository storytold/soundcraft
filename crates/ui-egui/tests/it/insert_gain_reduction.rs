//! The Compressor's window shows the levels in and out of that compressor and how much it turns the sound down, not the
//! track's first.

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

/// What a meter of the only open plugin window says, in words and as a value.
fn meter(h: &Harness<SoundApp>, name: &str) -> Option<(String, f64)> {
    let meter = h.query_by_role_and_label(Role::Meter, name)?;
    let node = meter.accesskit_node();
    Some((node.value().unwrap(), node.numeric_value().unwrap()))
}

fn shown(h: &Harness<SoundApp>) -> Option<(String, f64)> {
    meter(h, "GR, gain reduction")
}

#[test]
fn each_compressor_window_shows_its_own_gain_reduction() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    for (slot, plugin) in [(0, "compressor"), (2, "compressor"), (3, "gain")] {
        engine.execute("mix.insert", &json!({"track": "Vox", "slot": slot, "plugin": plugin})).unwrap();
    }
    let vox = engine.session().track_by_name("Vox").unwrap().id;
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        SoundApp::new(engine, None, Services::default()),
    );
    let mut open = |slot: usize| {
        h.state_mut().ui.plugin_windows = vec![(vox, slot)];
        h.run_steps(3);
        let meter = h.state_mut().meters.entry(vox).or_default();
        (meter.gr, meter.insert_gr[0], meter.insert_gr[2]) = (12.0, 12.0, 4.0);
        h.step();
        shown(&h)
    };
    let (first, third) = (open(0).unwrap(), open(2).unwrap());
    assert!(first.1 < 2.0 * third.1 && third.1 < -1.0, "{first:?} {third:?}");
    assert!(first.0.starts_with('-') && third.0.ends_with(" dB"), "{first:?} {third:?}");
    assert_eq!(open(3), None, "a plugin that never turns down has no bar");
    // Its own levels too, the louder one higher.
    h.state_mut().ui.plugin_windows = vec![(vox, 2)];
    h.run_steps(3);
    h.state_mut().meters.entry(vox).or_default().insert_levels[2] = [[0.1, 0.5], [0.1, 0.0]];
    h.step();
    let (before, after) = (meter(&h, "In level").unwrap(), meter(&h, "Out level").unwrap());
    assert!(before.1 > after.1 && after.1 > -60.0, "{before:?} {after:?}");
    // Nothing plays, so it comes to rest.
    h.state_mut().ui.plugin_windows = vec![(vox, 0)];
    // The meters fall by the clock, a quarter of a second a frame at most: five seconds, however fast the frames come.
    for _ in 0..20 {
        h.state_mut().advance_test_clock(std::time::Duration::from_millis(250));
        h.step();
    }
    assert_eq!(shown(&h), Some(("0.0 dB".into(), 0.0)));
    assert_eq!(meter(&h, "In level"), Some(("−∞ dB".into(), -60.0)));
}

/// A gate takes off the most at rest: a slow fall would hide that it opened for a short sound. A compressor's reading
/// falls as its track's does.
#[test]
fn an_open_gate_reads_so_at_once() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Drums"})).unwrap();
    for (slot, plugin) in [(0, "compressor"), (1, "expander_gate")] {
        engine.execute("mix.insert", &json!({"track": "Drums", "slot": slot, "plugin": plugin})).unwrap();
    }
    let drums = engine.session().track_by_name("Drums").unwrap().id;
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        SoundApp::new(engine, None, Services::default()),
    );
    h.state_mut().ui.plugin_windows = vec![(drums, 0), (drums, 1)];
    h.run_steps(3);
    let meter = h.state_mut().meters.entry(drums).or_default();
    (meter.gr, meter.insert_gr[0], meter.insert_gr[1]) = (60.0, 60.0, 60.0);
    // The meters go by the real clock.
    let shown = |h: &Harness<SoundApp>, slot: usize| h.state().meters[&drums].insert_gr[slot];
    while shown(&h, 1) > 3.0 {
        h.step();
    }
    assert!(shown(&h, 0) > 3.0 * shown(&h, 1), "gate {}, compressor {}", shown(&h, 1), shown(&h, 0));
    assert_eq!(shown(&h, 0), h.state().meters[&drums].gr);
}
