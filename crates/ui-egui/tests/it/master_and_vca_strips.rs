//! The mix doesn't pan a master fader or a VCA and takes no send from one, so neither shows a pan or a send slot.

use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

/// A stereo audio track, a master and a VCA, with both send sections and the I/O shown.
fn harness(window: MainWindow) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for (name, kind) in [("Vox", "audio"), ("Main", "master"), ("Lead", "vca")] {
        app.run("track.new", json!({"name": name, "kind": kind, "format": "stereo"})).unwrap();
        app.run("track.height", json!({"tracks": [name], "height": "large"})).unwrap();
    }
    for column in ["view.edit_io", "view.edit_sends_ae", "view.edit_sends_fj"] {
        app.run(column, json!({})).unwrap();
    }
    app.ui.mix_views = ["sends_ae", "sends_fj", "io"].map(String::from).to_vec();
    app.ui.window = window;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    h
}

fn send_slots(h: &Harness<'_, SoundApp>, track: &str) -> usize {
    ('A'..='J').filter(|letter| h.query_by_label_contains(&format!("Send {letter} for {track}")).is_some()).count()
}

#[test]
fn mix_strips_of_masters_and_vcas_have_no_pan_and_no_sends() {
    let h = harness(MainWindow::Mix);
    assert_eq!(h.query_all_by_label_contains("(drag; double-click centres)").count(), 2, "only Vox's left and right");
    for (track, sends) in [("Vox", 10), ("Main", 0), ("Lead", 0)] {
        assert_eq!(send_slots(&h, track), sends, "{track}");
    }
}

#[test]
fn a_masters_fader_takes_the_room_of_the_controls_it_lacks() {
    let h = harness(MainWindow::Mix);
    let (master, audio) = (h.get_by_label("Main level").rect(), h.get_by_label("Vox level").rect());
    assert_eq!(master.max.y, audio.max.y);
    assert!(master.min.y < audio.min.y - 90.0, "{master:?} {audio:?}");
}

#[test]
fn edit_rows_of_masters_and_vcas_have_no_pan_and_no_sends() {
    let h = harness(MainWindow::Edit);
    for (track, pan, sends) in [("Vox", true, 10), ("Main", false, 0), ("Lead", false, 0)] {
        assert_eq!(h.query_by_label_contains(&format!("{track} pan")).is_some(), pan, "{track}");
        assert_eq!(send_slots(&h, track), sends, "{track}");
        assert!(h.query_by_label_contains(&format!("{track} volume")).is_some(), "{track} has a volume");
    }
}

#[test]
fn the_output_window_of_a_master_or_vca_has_no_pan() {
    let mut h = harness(MainWindow::Mix);
    for (track, knobs) in [("Vox", 2), ("Main", 0), ("Lead", 0)] {
        let id = h.state().engine.session().track_by_name(track).unwrap().id;
        h.state_mut().ui.output_window = Some(id);
        h.run_steps(4);
        assert!(h.query_by_label(&format!("{track} output level")).is_some(), "{track}'s window is open");
        // The knobs, not the numbers under them.
        let label = format!("{track} output pan");
        let pan = h.query_all_by_label_contains(&label).filter(|n| n.accesskit_node().role() == Role::Slider);
        assert_eq!(pan.count(), knobs, "{track}");
    }
}
