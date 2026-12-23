//! #2336: the Mix window's Instrument section is labelled, with its slot, only on strips that can
//! host an instrument: instrument and MIDI tracks, and any strip already holding an instrument insert.

use egui::{Shape, vec2};
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_model::{Insert, TrackHeight};
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

#[test]
fn only_strips_that_can_host_an_instrument_show_the_instrument_section() {
    let mut engine = soundcraft_engine::Engine::default();
    for (name, kind) in [("Keys", "instrument"), ("Seq", "midi"), ("Vox", "audio"), ("Synth", "audio"), ("Verb", "aux")] {
        engine.execute("track.new", &json!({"name": name, "kind": kind})).unwrap();
    }
    let synth = engine.session().tracks.iter().find(|t| t.name == "Synth").unwrap().id;
    let instrument = soundcraft_dsp::plugins().iter().find(|p| p.is_instrument).unwrap();
    // `mix.insert` refuses an instrument now; a session saved before it did can still hold one.
    engine.session_mut().track_mut(synth).unwrap().mixer.inserts[0] = Some(soundcraft_model::Insert::new(instrument.id));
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
        assert!(h.query_by_label(&format!("Instrument for {track}")).is_some(), "{track}'s strip has an instrument slot");
    }
    assert!(h.query_by_label("Insert A for Synth").is_some(), "the instrument-insert strip's Instrument section shows that insert");
    assert!(h.query_by_label("Insert A for Vox").is_none(), "a plain audio strip's Instrument section has no slot");
    for track in ["Vox", "Verb"] {
        assert!(h.query_by_label(&format!("Instrument for {track}")).is_none(), "{track}'s strip has no instrument slot");
    }
}

/// `window` with an instrument track that plays `plugin`, and the pointer resting on the slot, which has to show `name`.
fn pointing_at_slot(window: MainWindow, plugin: &str, name: &str) -> egui_kittest::Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap();
    let keys = &mut engine.session_mut().tracks[0];
    keys.instrument = Some(Insert::new(plugin));
    keys.height = TrackHeight::Large;
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.window = window;
    app.ui.mix_views.push("instruments".into());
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
    let slot = h.output().shapes.iter().find(|s| text(&s.shape) == name).unwrap_or_else(|| panic!("{window:?} doesn't show {name}"));
    let at = slot.shape.visual_bounding_rect().left_center() + vec2(4.0, 0.0);
    h.hover_at(at);
    h.run_steps(60);
    h
}

fn text(shape: &Shape) -> String {
    if let Shape::Text(t) = shape { t.galley.text().to_string() } else { String::new() }
}

const NOT_INSTALLED: &str = "clap:org.soundcraft.test.not-installed";

/// Its id stands for its name, as in an insert's slot. An empty slot would say that the session has lost it.
#[test]
fn an_instrument_that_is_not_installed_shows_in_its_slot() {
    let _hosts = crate::plugin_manager::scanning_hosts();
    for window in [MainWindow::Mix, MainWindow::Edit] {
        pointing_at_slot(window, NOT_INSTALLED, NOT_INSTALLED);
    }
}

/// The slot has room for a short name only.
#[test]
fn the_hover_text_of_an_instruments_slot_names_it_in_full() {
    let _hosts = crate::plugin_manager::scanning_hosts();
    for (plugin, short, full) in [("drum_synth", "Drums", "Drum Synth"), (NOT_INSTALLED, NOT_INSTALLED, NOT_INSTALLED)] {
        for (window, hover) in [(MainWindow::Mix, format!("{full}\nClick: open instrument")), (MainWindow::Edit, format!("Instrument: {full}"))] {
            let h = pointing_at_slot(window, plugin, short);
            assert!(h.output().shapes.iter().any(|s| text(&s.shape).starts_with(&hover)), "{window:?}, {full}");
        }
    }
}

/// A preset whose sampler sample isn't in this session says so in the Mix window too: shown on a
/// status line there and announced through its live region, as the Edit window's status line is.
#[test]
fn a_missing_sample_warning_is_shown_and_announced_in_the_mix_window() {
    use egui_kittest::kittest::NodeT;
    use soundcraft_ui_egui::dialogs::Dialog;

    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("missing-sample-{}.json", std::process::id()));
    let mut engine = soundcraft_engine::Engine::default();
    for name in ["Seq", "Dest"] {
        engine.execute("track.new", &json!({"name": name, "kind": "midi"})).unwrap();
    }
    let id = |e: &soundcraft_engine::Engine, n: &str| e.session().tracks.iter().find(|t| t.name == n).unwrap().id;
    let (seq, dest) = (id(&engine, "Seq"), id(&engine, "Dest"));
    engine.execute("mix.instrument", &json!({"track": seq.0, "plugin": "sampler"})).unwrap();
    // A sample this session doesn't hold, so loading the preset can't find it.
    engine.session_mut().track_mut(seq).unwrap().instrument.as_mut().unwrap().sample = Some(soundcraft_model::SourceId(9_999));
    engine.execute("track.save_preset", &json!({"path": path.to_string_lossy(), "track": seq.0})).unwrap();
    engine.execute("edit.select", &json!({"tracks": [dest.0]})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    app.run("window.mix", json!({})).unwrap();
    assert!(app.dialogs.open_for_command(&app.engine, "track.load_preset"));
    let Some(Dialog::PathPrompt { path: field, .. }) = app.dialogs.open.as_mut() else { panic!("Load Track Preset asks for a path") };
    *field = path.to_string_lossy().into_owned();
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
    h.run_steps(3);
    h.get_by_label("OK").click();
    h.run_steps(3);
    let _ = std::fs::remove_file(&path);
    assert!(h.state().ui.status.contains("isn't in this session"), "the load warns: {}", h.state().ui.status);
    let warning = h.state().ui.status.clone();
    let shown = h.output().shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.job.text.contains(&warning)));
    assert!(shown, "the Mix window shows the warning");
    let said = h
        .query_all_by_role(egui::accesskit::Role::Status)
        .any(|n| n.accesskit_node().label().is_some_and(|l| l == warning) && n.accesskit_node().live() == egui::accesskit::Live::Polite);
    assert!(said, "and a live region reads it out");
}

/// A long status (a long file name) wraps in a narrow Mix window rather than running off its edge.
#[test]
fn a_long_status_wraps_in_a_narrow_mix_window() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("window.mix", json!({})).unwrap();
    let name = "a very long sample file name that a narrow window can't show on one line".repeat(3);
    app.ui.say(format!("The sampler's sample isn't in this session: load {name}.wav again"));
    let width = 480.0;
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(width, 600.0))
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let text = h
        .output()
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.job.text.contains(&name) => Some(t.visual_bounding_rect()),
            _ => None,
        })
        .expect("the Mix window shows the status");
    assert!(text.max.x <= width, "the status stays inside the window: {text:?}");
    assert!(text.max.y <= 600.0, "and all its lines are on screen: {text:?}");
}

/// A status of many lines (a file name with line breaks in it) takes a few lines of a short Mix
/// window at most, so the strips stay in view; all of it is still in its accessible text.
#[test]
fn a_status_of_many_lines_keeps_the_mix_window_in_view() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Keys", "kind": "instrument"})).unwrap();
    app.run("window.mix", json!({})).unwrap();
    let name = (1..=40).map(|i| format!("part {i}")).collect::<Vec<_>>().join("\n");
    let warning = format!("The sampler's sample isn't in this session: load {name} again");
    app.ui.say(warning.clone());
    let height = 320.0;
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(480.0, height))
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let text = h
        .output()
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.job.text.contains("part 1") => Some(t.visual_bounding_rect()),
            _ => None,
        })
        .expect("the Mix window shows the status");
    assert!(text.height() < height / 4.0, "the status takes a few lines, not the window: {text:?}");
    let keys: Vec<_> = h.query_all_by_label("Keys").map(|n| n.rect()).collect();
    assert!(keys.iter().any(|r| r.max.y < text.min.y), "Keys stays in view above it: {keys:?}");
    assert!(h.query_by(|n| n.value().is_some_and(|v| v == warning)).is_some(), "the status line's accessible text has all of it");
}

/// A preset saved while its sampler's sample has no audio in this session says it is incomplete,
/// in the status and its live region, rather than look like a whole save.
#[test]
fn saving_a_preset_without_its_samples_audio_says_so() {
    use soundcraft_ui_egui::dialogs::Dialog;

    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("incomplete-sample-{}.json", std::process::id()));
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Seq", "kind": "midi"})).unwrap();
    let seq = engine.session().tracks.iter().find(|t| t.name == "Seq").unwrap().id;
    engine.execute("mix.instrument", &json!({"track": seq.0, "plugin": "sampler"})).unwrap();
    // A sample with no audio here, as when its file couldn't be read.
    engine.session_mut().track_mut(seq).unwrap().instrument.as_mut().unwrap().sample = Some(soundcraft_model::SourceId(9_999));
    engine.execute("edit.select", &json!({"tracks": [seq.0]})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    app.run("window.mix", json!({})).unwrap();
    assert!(app.dialogs.open_for_command(&app.engine, "track.save_preset"));
    let Some(Dialog::PathPrompt { path: field, .. }) = app.dialogs.open.as_mut() else { panic!("Save Track Preset asks for a path") };
    *field = path.to_string_lossy().into_owned();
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
    h.run_steps(3);
    h.get_by_label("OK").click();
    h.run_steps(3);
    let _ = std::fs::remove_file(&path);
    let status = h.state().ui.status.clone();
    assert!(status.contains("no audio in this session"), "the save says it is incomplete: {status:?}");
}
