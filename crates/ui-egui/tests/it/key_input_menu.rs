//! The Key Input menu of a dynamics plugin window picks the bus its detector listens to; a bus that
//! already carries the track's own signal can't be picked.

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn the_key_menu_sets_a_bus_and_greys_out_a_feedback_loop() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    for (track, bus) in [("Kick", "Kick Key"), ("Bass", "Bass Key")] {
        app.run("setup.io", json!({"action": "create_bus", "name": bus})).unwrap();
        app.run("mix.send", json!({"track": track, "slot": 1, "bus": bus})).unwrap();
    }
    app.run("mix.insert", json!({"track": "Bass", "slot": 0, "plugin": "compressor"})).unwrap();
    app.run("window.plugin", json!({"track": "Bass", "slot": 0})).unwrap();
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
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Key Input").click();
    h.run_steps(3);
    let bus = |h: &Harness<'_, SoundApp>, name: &str| h.get_by_role_and_label(egui::accesskit::Role::Button, name).accesskit_node().is_disabled();
    assert!(bus(&h, "Bass Key"), "the bass feeds Bass Key: picking it would feed back");
    assert!(!bus(&h, "Kick Key"));
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Kick Key").click();
    h.run_steps(3);
    let s = h.state().engine.session();
    let ins = s.track_by_name("Bass").unwrap().mixer.inserts[0].clone().unwrap();
    assert_eq!(ins.key, s.bus_by_name("Kick Key").map(|b| b.id));
}
