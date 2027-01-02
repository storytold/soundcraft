//! What the window of a third-party instrument shows: the way to its own editor, or its settings when it has none.

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp};

struct Editor;

impl soundcraft_dsp::PluginEditor for Editor {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        false
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
}

#[test]
fn an_instrument_without_an_editor_is_set_in_its_window() {
    crate::track_preset_state::install_clap_fixture();
    let mut engine = soundcraft_engine::Engine::default();
    let made = engine.execute("track.new", &json!({"name": "Keys", "kind": "instrument", "instrument": "clap:org.soundcraft.test.synth"})).unwrap();
    let track = TrackId(made["tracks"][0].as_u64().unwrap());
    let player = soundcraft_playback::Player::with_generations(engine.session_arc(), engine.state_generations(), &Default::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1400.0, 900.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            SoundApp::new(engine, Some(player), Services::default()),
        );
    h.run_steps(3);
    let reply = h.state_mut().run("window.plugin", json!({"track": "Keys", "slot": "instrument"})).unwrap();
    assert_eq!(reply["editor"], "none", "{reply}");
    h.run_steps(4);
    let volume =
        |h: &Harness<SoundApp>| h.query_all_by_role(Role::Slider).filter(|n| n.accesskit_node().label().as_deref() == Some("Volume")).count();
    let own = |h: &Harness<SoundApp>| h.query_by_label_contains("in the plugin's own editor").is_some();
    assert_eq!((volume(&h), own(&h)), (1, false), "its settings, and no word of an editor it doesn't have");

    let value = |h: &Harness<SoundApp>| h.state().engine.session().track(track).unwrap().instrument.as_ref().unwrap().params.values().next().copied();
    assert_eq!(value(&h), None);
    h.query_all_by_role(Role::Slider).find(|n| n.accesskit_node().label().as_deref() == Some("Volume")).unwrap().focus();
    h.run_steps(2);
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(3);
    assert!(value(&h).is_some_and(|v| v > 1.0), "the slider sets it: {:?}", value(&h));

    h.state().player().unwrap().set_editor(track, soundcraft_mix::INSTRUMENT_SLOT, Box::new(Editor));
    h.run_steps(4);
    assert_eq!((volume(&h), own(&h)), (0, true), "one with an editor is set there");
}
