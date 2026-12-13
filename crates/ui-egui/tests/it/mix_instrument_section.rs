//! #2336: the Mix window's Instrument section is labelled, with its slot, only on strips that can
//! host an instrument: instrument and MIDI tracks, and any strip already holding an instrument insert.

use egui::{Shape, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn only_strips_that_can_host_an_instrument_show_the_instrument_section() {
    let mut engine = soundcraft_engine::Engine::default();
    for (name, kind) in [("Keys", "instrument"), ("Seq", "midi"), ("Vox", "audio"), ("Synth", "audio"), ("Verb", "aux")] {
        engine.execute("track.new", &json!({"name": name, "kind": kind})).unwrap();
    }
    let synth = engine.session().tracks.iter().find(|t| t.name == "Synth").unwrap().id;
    let instrument = soundcraft_dsp::plugins().iter().find(|p| p.is_instrument).unwrap();
    engine.execute("mix.insert", &json!({"track": synth.0, "slot": 0, "plugin": instrument.id})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    app.run("window.mix", json!({})).unwrap();
    app.run("view.mix_section", json!({"section": "instruments"})).unwrap();
    // Hide Inserts A-E, so the only insert slots left are the Instrument section's own.
    app.run("view.mix_section", json!({"section": "inserts_ae"})).unwrap();
    assert!(!app.ui.mix_views.iter().any(|v| v == "inserts_ae"));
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
    assert_eq!(labels, 3, "labelled on the instrument, MIDI and instrument-insert strips; not on the plain audio or aux strips");
    for track in ["Keys", "Seq"] {
        assert!(h.query_by_label_contains(&format!("Instrument for {track}")).is_some(), "{track}'s strip has an instrument slot");
    }
    assert!(h.query_by_label("Insert A for Synth").is_some(), "the instrument-insert strip's Instrument section shows that insert");
    assert!(h.query_by_label("Insert A for Vox").is_none(), "a plain audio strip's Instrument section has no slot");
    for track in ["Vox", "Verb"] {
        assert!(h.query_by_label_contains(&format!("Instrument for {track}")).is_none(), "{track}'s strip has no instrument slot");
    }
}

/// A filled instrument slot's name starts with the plugin name it shows, then says whose it is.
#[test]
fn instrument_slot_is_named_by_the_plugin_it_shows() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Seq", "kind": "midi"})).unwrap();
    let seq = engine.session().tracks.iter().find(|t| t.name == "Seq").unwrap().id;
    engine.execute("mix.instrument", &json!({"track": seq.0, "plugin": "subtractive_synth"})).unwrap();
    let shown = soundcraft_dsp::plugin_info("subtractive_synth").unwrap().short_name;
    let mut app = SoundApp::new(engine, None, Services::default());
    app.run("window.mix", json!({})).unwrap();
    app.run("view.mix_section", json!({"section": "instruments"})).unwrap();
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
    let slot = h.get_by_label_contains("Instrument for Seq");
    let name = slot.accesskit_node().label().unwrap_or_default();
    assert!(name.starts_with(shown), "{name:?} starts with the shown {shown:?}");
}

/// A hosted instrument's slot opens its plugin on a click and its menu on a right-click; from the
/// keyboard, Shift+F10 or the Menu key opens that menu too, and Escape closes it with the slot
/// focused again, so the keys work a second time.
#[test]
fn a_hosted_instrument_slot_opens_its_menu_from_the_keyboard() {
    // The menu lists the built-in instruments under this entry.
    let search = "Built-in";
    for key in [(egui::Modifiers::SHIFT, egui::Key::F10), (egui::Modifiers::NONE, egui::Key::Menu)] {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"name": "Seq", "kind": "midi"})).unwrap();
        let seq = engine.session().tracks.iter().find(|t| t.name == "Seq").unwrap().id;
        // A hosted plugin no scan has found: the app's floating windows would drop its plugin window
        // as unresolved, so only the Mix window is drawn, and an opened window stays in the list.
        engine.session_mut().track_mut(seq).unwrap().instrument = Some(soundcraft_model::Insert::new("clap:test.hosted"));
        let mut app = SoundApp::new(engine, None, Services::default());
        app.run("window.mix", json!({})).unwrap();
        app.run("view.mix_section", json!({"section": "instruments"})).unwrap();
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(soundcraft_ui_egui::framework::install_headless)
            .with_size(vec2(1600.0, 1000.0))
            .build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(ui.ctx());
                    soundcraft_ui_egui::mix_window::show(app, ui);
                },
                app,
            );
        h.run_steps(4);
        assert!(h.query_by_label(search).is_none(), "the menu starts closed");
        h.get_by_label_contains("Instrument for Seq").focus();
        h.run_steps(2);
        for round in 0..2 {
            h.key_press_modifiers(key.0, key.1);
            h.run_steps(3);
            assert!(h.query_by_label(search).is_some(), "{key:?} opens the instrument menu (round {round})");
            assert!(h.state().ui.plugin_windows.is_empty(), "{key:?} doesn't open the plugin window");
            h.key_press(egui::Key::Escape);
            h.run_steps(3);
            assert!(h.query_by_label(search).is_none(), "Escape closes the menu");
        }
        // Once the keyboard's menu is closed, a click opens the plugin window as before.
        h.get_by_label_contains("Instrument for Seq").click();
        h.run_steps(3);
        assert!(h.query_by_label(search).is_none(), "{key:?}: a click after the keyboard's menu doesn't open the menu");
        assert_eq!(h.state().ui.plugin_windows.len(), 1, "{key:?}: a click after the keyboard's menu opens the plugin window");
        // And a right-click opens the menu at the pointer again.
        h.get_by_label_contains("Instrument for Seq").click_secondary();
        h.run_steps(3);
        assert!(h.query_by_label(search).is_some(), "{key:?}: a right-click after the keyboard's menu opens the menu");
    }
}
