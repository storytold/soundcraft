//! With the plug-in pack in use, as in the desktop app, its plug-ins are offered in place of the built-in effects. In a
//! binary of its own: it is chosen for a whole run.

use egui::{Event, PointerButton, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

fn click(h: &mut Harness<'_, SoundApp>, label: &str) {
    let pos = h.get_by_label(label).rect().center();
    h.event(Event::PointerMoved(pos));
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.run_steps(2);
    }
}

#[test]
fn the_pack_is_offered_and_the_effects_it_replaces_are_not() {
    soundcraft_engine::pack::use_pack(Vec::new());
    soundcraft_clap_host::set_system_folders(false);
    soundcraft_vst3_host::set_system_folders(false);
    soundcraft_clap_host::scan();
    soundcraft_vst3_host::scan();
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Voice"})).unwrap();
    app.run("edit.select", json!({"tracks": ["Voice"]})).unwrap();
    let listed = app.run("plugins.list", json!({})).unwrap().to_string();
    assert!(!listed.contains("\"cleanq\"") && !listed.contains("\"room_reverb\""));
    assert!(listed.contains("\"relay\"") && listed.contains("\"dither\"") && listed.contains("\"sampler\""));
    // A session that has one still plays it.
    app.run("mix.insert", json!({"track": "Voice", "slot": 0, "plugin": "compressor"})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    click(&mut h, "AudioSuite");
    click(&mut h, "Built-in Plugins");
    for menu in ["Equalization", "Dynamics", "Delay and Reverb", "Effects", "Analyzers", "Sampler"] {
        assert!(h.query_by_label(menu).is_some(), "{menu}");
    }
    assert!(h.query_by_label("Harmonic").is_none());
    click(&mut h, "Dynamics");
    click(&mut h, "Transient Shaper");
    // None is there in a test: it says where to get it.
    assert!(h.state().ui.status.contains("open-transient-shaper"), "{}", h.state().ui.status);
}
