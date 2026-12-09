//! An empty session offers the ways to start as named buttons over the timeline; Record on a New Track leaves a
//! record-enabled track, and with a track the hint is gone.

use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};
use soundcraft_engine::Engine;
use soundcraft_ui_egui::{Services, SoundApp};

fn harness(engine: Engine) -> Harness<'static, SoundApp> {
    let app = SoundApp::new(engine, None, Services::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    h
}

const STARTS: [&str; 3] = ["New Track…", "Import Audio…", "Record on a New Track"];

#[test]
fn an_empty_session_offers_named_ways_to_start_and_record_leaves_an_armed_track() {
    let mut h = harness(Engine::default());
    assert!(h.state().engine.session().tracks.is_empty());
    for name in STARTS {
        assert!(h.query_by_role_and_label(Role::Button, name).is_some(), "the empty session offers {name} as a button");
    }
    let at = h.get_by_role_and_label(Role::Button, "Record on a New Track").rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.run_steps(2);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(2);
    }
    h.run_steps(3);
    let tracks = &h.state().engine.session().tracks;
    assert!(!tracks.is_empty(), "Record on a New Track adds a track");
    assert!(tracks.iter().any(|t| t.mixer.record_arm), "and record-enables it");
    for name in STARTS {
        assert!(h.query_by_role_and_label(Role::Button, name).is_none(), "with a track the hint is gone ({name})");
    }
}

#[test]
fn a_session_with_tracks_shows_no_hint() {
    let h = harness(soundcraft_engine::demo::demo_engine());
    assert!(h.query_by_role_and_label(Role::Button, STARTS[2]).is_none(), "the demo session shows no start hint");
}
