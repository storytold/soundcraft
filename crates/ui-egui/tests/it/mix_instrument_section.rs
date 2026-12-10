//! The Mix window's Instrument section is labelled only on strips that can host an instrument.

use egui::{Shape, vec2};
use serde_json::json;
use soundcraft_model::TrackKind;
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn only_strips_that_can_host_an_instrument_show_the_instrument_section() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("window.mix", json!({})).unwrap();
    app.run("view.mix_section", json!({"section": "instruments"})).unwrap();
    let kinds: Vec<TrackKind> = app.engine.session().tracks.iter().map(|t| t.kind).collect();
    let hosts = kinds.iter().filter(|k| matches!(k, TrackKind::Instrument | TrackKind::Midi)).count();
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
    let labels = h.output().shapes.iter().filter(|s| matches!(&s.shape, Shape::Text(t) if t.galley.job.text == "INSTRUMENT")).count();
    assert!(hosts > 0 && hosts < kinds.len(), "the demo has strips of both sorts");
    assert_eq!(labels, hosts, "one INSTRUMENT label per instrument or MIDI strip, none on audio, aux or master strips");
}
