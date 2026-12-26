//! The Mix window's PREAMP row is the input trim: only audio tracks have an input to trim.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, accesskit::Role, pos2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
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

/// An instrument or MIDI track has no input to trim, but a trim an older session saved on it still
/// sets its level. Its strip shows that trim and sets it back to 0 dB, and Undo brings it back.
#[test]
fn a_saved_trim_on_a_track_without_input_shows_and_resets() {
    let mut engine = soundcraft_engine::Engine::default();
    for (name, kind) in [("Keys", "instrument"), ("Seq", "midi"), ("Pad", "instrument")] {
        engine.execute("track.new", &json!({"name": name, "kind": kind})).unwrap();
    }
    let id = |e: &soundcraft_engine::Engine, n: &str| e.session().tracks.iter().find(|t| t.name == n).unwrap().id;
    for name in ["Keys", "Seq"] {
        let t = id(&engine, name);
        engine.execute("mix.trim", &json!({"tracks": [t.0], "db": -12.0})).unwrap();
    }
    let mut app = SoundApp::new(engine, None, Services::default());
    app.run("window.mix", json!({})).unwrap();
    app.run("view.mix_section", json!({"section": "mic_preamps"})).unwrap();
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
    let reset = |h: &egui_kittest::Harness<'_, SoundApp>, name: &str| {
        h.query_all_by_label_contains("-12.0 dB, reset PREAMP trim").filter(|n| n.accesskit_node().label().is_some_and(|l| l.ends_with(name))).count()
    };
    for name in ["Keys", "Seq"] {
        assert_eq!(reset(&h, name), 1, "{name}'s saved trim is shown, with a way back to 0 dB");
    }
    assert_eq!(reset(&h, "Pad"), 0, "a track without a saved trim keeps an empty PREAMP row");
    let trim = |h: &egui_kittest::Harness<'_, SoundApp>, name: &str| {
        h.state().engine.session().tracks.iter().find(|t| t.name == name).unwrap().mixer.trim_db
    };
    h.query_all_by_label_contains("-12.0 dB, reset PREAMP trim")
        .find(|n| n.accesskit_node().label().is_some_and(|l| l.ends_with("Keys")))
        .unwrap()
        .click();
    h.run_steps(2);
    assert_eq!(trim(&h, "Keys"), 0.0, "the reset sets the trim to 0 dB");
    assert!(trim(&h, "Seq") < 0.0, "only that strip's trim");
    assert_eq!(reset(&h, "Keys"), 0, "with no trim left, the row is empty again");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    assert!(trim(&h, "Keys") < 0.0, "Undo brings the saved trim back");
}

/// The mixer reads no trim on a Master or VCA strip, so a trim saved on one changes nothing and
/// its strip offers no reset, as if it did.
#[test]
fn master_and_vca_strips_offer_no_trim_reset() {
    let mut engine = soundcraft_engine::Engine::default();
    for (name, kind) in [("Main", "master"), ("Lead", "vca"), ("Keys", "instrument")] {
        engine.execute("track.new", &json!({"name": name, "kind": kind})).unwrap();
    }
    for name in ["Main", "Lead", "Keys"] {
        let t = engine.session().tracks.iter().find(|t| t.name == name).unwrap().id;
        engine.execute("mix.trim", &json!({"tracks": [t.0], "db": -12.0})).unwrap();
    }
    let mut app = SoundApp::new(engine, None, Services::default());
    app.run("window.mix", json!({})).unwrap();
    app.run("view.mix_section", json!({"section": "mic_preamps"})).unwrap();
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
    let reset = |name: &str| {
        h.query_all_by_label_contains("-12.0 dB, reset PREAMP trim").filter(|n| n.accesskit_node().label().is_some_and(|l| l.ends_with(name))).count()
    };
    assert_eq!(reset("Keys"), 1, "an instrument strip shows its saved trim");
    for name in ["Main", "Lead"] {
        assert_eq!(reset(name), 0, "{name}'s strip doesn't read a trim, so offers no reset");
    }
}

/// In a narrow strip the reset button still shows the trim it removes: the amount is painted
/// whole, not cut off behind the word for the action.
#[test]
fn a_saved_trim_shows_its_amount_in_a_narrow_strip() {
    let mut engine = soundcraft_engine::Engine::default();
    for (name, kind) in [("Keys", "instrument"), ("Seq", "midi")] {
        engine.execute("track.new", &json!({"name": name, "kind": kind})).unwrap();
        let t = engine.session().tracks.iter().find(|t| t.name == name).unwrap().id;
        engine.execute("mix.trim", &json!({"tracks": [t.0], "db": -12.0})).unwrap();
    }
    let mut app = SoundApp::new(engine, None, Services::default());
    app.run("window.mix", json!({})).unwrap();
    app.run("view.mix_section", json!({"section": "mic_preamps"})).unwrap();
    app.ui.narrow_mix = true;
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
    // The glyphs actually laid out, so an elided label shows as cut off.
    let painted: Vec<String> = h
        .output()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.rows.iter().flat_map(|r| r.glyphs.iter().map(|g| g.chr)).collect()),
            _ => None,
        })
        .collect();
    let whole = painted.iter().filter(|p| p.contains("-12.0")).count();
    assert_eq!(whole, 2, "each narrow strip paints its whole saved trim; painted: {painted:?}");
    // Its name starts with what is painted, then says what it does.
    for name in ["Keys", "Seq"] {
        let named = h
            .query_all_by_label_contains(name)
            .filter_map(|n| n.accesskit_node().label())
            .any(|l| painted.iter().any(|p| p.contains("-12.0") && l.starts_with(p.as_str())) && l.contains("reset"));
        assert!(named, "{name}'s reset is named starting with its painted amount");
    }
}

#[test]
fn an_input_trim_typed_in_the_mix_window_is_one_undo_step_also_with_digits_selected_with_the_mouse() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Gtr"})).unwrap();
    app.run("window.mix", json!({})).unwrap();
    app.run("view.mix_section", json!({"section": "mic_preamps"})).unwrap();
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
    let trim = |h: &Harness<'_, SoundApp>| h.state().engine.session().track_by_name("Gtr").unwrap().mixer.trim_db;
    let press = |h: &mut Harness<'_, SoundApp>, along: &[Pos2]| {
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.event(Event::PointerMoved(along[0]));
        h.event(button(along[0], true));
        for at in &along[1..] {
            h.event(Event::PointerMoved(*at));
        }
        h.event(button(along[along.len() - 1], false));
        h.run_steps(2);
    };
    let field = h.get_by_role_and_label(Role::SpinButton, "PREAMP, Input Trim, Gtr (dB)").rect();
    // A click opens the field, with its text selected.
    press(&mut h, &[field.center()]);
    h.event(Event::Text("-6".into()));
    h.run_steps(2);
    assert_eq!(trim(&h), -6.0);
    press(&mut h, &[0.95, 0.75, 0.5, 0.25, 0.05].map(|x: f32| pos2(egui::lerp(field.x_range(), x), field.center().y)));
    h.event(Event::Text("-9".into()));
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(trim(&h), -9.0, "the text that was selected is replaced");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(trim(&h), 0.0);
}
