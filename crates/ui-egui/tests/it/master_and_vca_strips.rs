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
    let mut h = harness(MainWindow::Mix);
    h.state_mut().run("view.mix_rows", json!({"section": "sends", "rows": 10})).unwrap();
    h.run_steps(4);
    assert_eq!(h.query_all_by_label_contains("(drag; double-click centres)").count(), 2, "only Vox's left and right");
    for (track, sends) in [("Vox", 10), ("Main", 0), ("Lead", 0)] {
        assert_eq!(send_slots(&h, track), sends, "{track}");
    }
}

/// Every fader starts and ends at the same height, whatever the strip has above it.
fn assert_level(h: &Harness<'_, SoundApp>) {
    let faders = ["Vox", "Main", "Lead"].map(|name| h.get_by_label(&format!("{name} level")).rect().y_range());
    assert!(faders.iter().all(|f| (f.min - faders[0].min).abs() < 0.1 && (f.max - faders[0].max).abs() < 0.1), "{faders:?}");
}

#[test]
fn faders_are_level_on_every_strip_however_the_sections_are_sized() {
    let mut h = harness(MainWindow::Mix);
    assert_level(&h);
    let tall = |h: &Harness<'_, SoundApp>| h.get_by_label("Main level").rect().height();
    let before = tall(&h);
    h.state_mut().ui.mix_views = ["all".to_owned()].to_vec();
    for (section, rows) in [("inserts_ae", 2), ("sends_ae", 1), ("io", 0)] {
        h.state_mut().run("view.mix_rows", json!({"section": section, "rows": rows})).unwrap();
        h.run_steps(4);
        assert_level(&h);
    }
    h.state_mut().ui.mix_views = ["io".to_owned()].to_vec();
    h.run_steps(4);
    assert_level(&h);
    assert!(tall(&h) > before + 100.0, "less above gives every fader more room");
    // Surround panners are taller than the knobs, and only some strips have one.
    h.state_mut().run("setup.main_format", json!({"format": "5.1"})).unwrap();
    h.run_steps(6);
    assert_level(&h);
}

#[test]
fn a_master_switches_the_metronome_and_mono_and_mutes_the_mix() {
    let mut h = harness(MainWindow::Mix);
    let mono = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.flag("options.mono_output");
    for on in [true, false] {
        h.get_by_label_contains("Mono output:").click();
        h.run_steps(3);
        assert_eq!(mono(&h), on);
    }
    let click = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.click;
    let was = click(&h);
    for on in [!was, was] {
        h.get_by_label_contains("Metronome:").click();
        h.run_steps(3);
        assert_eq!(click(&h), on);
    }
    h.get_by_label("Mute for Main").click();
    h.run_steps(3);
    let muted = |h: &Harness<'_, SoundApp>, name: &str| h.state().engine.session().track_by_name(name).unwrap().mixer.mute;
    assert!(muted(&h, "Main") && !muted(&h, "Vox"));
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
