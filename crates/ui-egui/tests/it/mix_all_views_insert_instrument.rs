//! #2333: with Views › All on, an instrument held in an insert slot shows twice, in the Instrument
//! section and in its Inserts row. The two copies are separate controls, each reaching the
//! accessibility tree, not one egui id drawn twice.

use egui::vec2;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn an_insert_instrument_shown_twice_is_two_controls() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    let vox = engine.session().tracks[0].id;
    engine.execute("mix.insert", &json!({"track": vox.0, "slot": 0, "plugin": "sampler"})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    app.run("window.mix", json!({})).unwrap();
    app.run("view.mix_section", json!({"section": "all"})).unwrap();
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1600.0, 1000.0))
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    for _ in 0..4 {
        h.step();
    }
    // One egui id drawn twice is one accessibility node; two controls are two.
    let nodes = h.query_all_by_label("Insert A for Vox").count();
    assert_eq!(nodes, 2, "the Instrument section's copy and Insert A are separate controls");
}
