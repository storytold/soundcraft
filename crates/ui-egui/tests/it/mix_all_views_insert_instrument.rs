//! #2333: with Views › All on, an instrument held in an insert slot shows twice, in the Instrument
//! section and in its Inserts row. The two copies are separate controls, each reaching the
//! accessibility tree, not one egui id drawn twice.

use egui::vec2;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

/// An instrument in an insert, as a session loaded from a file can hold one (`mix.insert` refuses to put one there).
fn instrument_in_insert(engine: &mut soundcraft_engine::Engine, track: soundcraft_model::TrackId, slot: usize) {
    let mut insert = soundcraft_model::Insert::new("sampler");
    for p in soundcraft_dsp::plugin_info("sampler").map_or(&[][..], |i| i.params) {
        insert.params.insert(p.id.to_string(), p.default);
    }
    engine.session_mut().track_mut(track).unwrap().mixer.inserts[slot] = Some(insert);
}

#[test]
fn an_insert_instrument_shown_twice_is_two_controls() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    let vox = engine.session().tracks[0].id;
    instrument_in_insert(&mut engine, vox, 0);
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

/// Vox's plugin window opened from the Instrument section's copy of Insert A, closed after the
/// Instruments view is hidden, gives focus to the copy still shown, in the Inserts row; showing
/// Instruments again later doesn't pull the focus over to that copy.
#[test]
fn closing_a_window_opened_from_a_hidden_copy_focuses_the_copy_shown() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    let vox = engine.session().tracks[0].id;
    instrument_in_insert(&mut engine, vox, 0);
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
    h.run_steps(4);
    // The Instrument section is above the Inserts rows: its copy is the higher one.
    let copies = |h: &egui_kittest::Harness<'_, SoundApp>| {
        let mut c: Vec<_> = h.query_all_by_label("Insert A for Vox").map(|n| (n.rect().min.y, n.is_focused())).collect();
        c.sort_by(|a, b| a.0.total_cmp(&b.0));
        c
    };
    let icons =
        |h: &egui_kittest::Harness<'_, SoundApp>| h.query_all_by_label("Window of Insert A for Vox").map(|n| n.rect().min.y).fold(f32::MAX, f32::min);
    let top = icons(&h);
    h.query_all_by_label("Window of Insert A for Vox").find(|n| n.rect().min.y == top).expect("the Instrument section's copy").click();
    h.run_steps(4);
    assert_eq!(h.state().ui.plugin_windows, [(vox, 0)], "the click opened the plugin's window");
    h.state_mut().run("view.mix_section", json!({"section": "instruments"})).unwrap();
    h.run_steps(2);
    h.state_mut().run("window.plugin_close", json!({"track": vox.0, "slot": 0})).unwrap();
    h.run_steps(4);
    let shown = copies(&h);
    assert_eq!(shown.len(), 1, "only the Inserts row's copy shows");
    assert!(shown[0].1, "focus went to the copy still shown");
    h.state_mut().run("view.mix_section", json!({"section": "instruments"})).unwrap();
    h.run_steps(4);
    let both = copies(&h);
    assert_eq!(both.len(), 2);
    assert!(!both[0].1 && both[1].1, "showing the Instrument section again leaves the focus where it is: {both:?}");
}
