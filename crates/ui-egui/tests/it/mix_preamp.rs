//! The Mix window's PREAMP row is the input trim: only audio tracks have an input to trim.

use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::TrackKind;
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn input_trim_is_offered_on_audio_strips_only() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    // The demo has no MIDI track: add one, so every kind without an audio input is covered.
    app.run("track.new", json!({"name": "Seq", "kind": "midi"})).unwrap();
    app.run("window.mix", json!({})).unwrap();
    app.run("view.mix_section", json!({"section": "mic_preamps"})).unwrap();
    let tracks: Vec<(String, TrackKind)> = app.engine.session().tracks.iter().map(|t| (t.name.clone(), t.kind)).collect();
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(egui::vec2(1600.0, 1000.0))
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
    let (mut audio, mut other) = (0, 0);
    for (name, kind) in &tracks {
        let shown = h.query_all_by_label(&format!("PREAMP, Input Trim, {name} (dB)")).count();
        if *kind == TrackKind::Audio {
            audio += 1;
            assert_eq!(shown, 1, "{name} is an audio track: its strip has a trim");
        } else {
            other += 1;
            assert_eq!(shown, 0, "{name} ({kind:?}) takes no audio input: no trim");
        }
    }
    assert!(audio > 0 && other > 0, "the demo has audio and other strips");
    assert!(tracks.iter().any(|(_, k)| *k == TrackKind::Midi), "a MIDI strip is checked too");
}

/// The trim's name starts with the row's visible label, in the interface language.
#[test]
fn input_trim_is_named_by_its_translated_label() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("window.mix", json!({})).unwrap();
    app.run("view.mix_section", json!({"section": "mic_preamps"})).unwrap();
    app.ui.language = soundcraft_ui_egui::localization::Language::French;
    let name = app.engine.session().tracks.iter().find(|t| t.kind == TrackKind::Audio).map(|t| t.name.clone()).unwrap();
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(egui::vec2(1600.0, 1000.0))
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    let label = soundcraft_ui_egui::localization::Language::French.text("PREAMP");
    assert_ne!(label, "PREAMP", "the test runs in French");
    assert!(
        h.query_all_by_label_contains(&name).any(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with(label))),
        "a control for {name} is named starting with {label}"
    );
}
