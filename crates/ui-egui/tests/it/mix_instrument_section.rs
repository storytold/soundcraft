//! #2336: the Mix window's Instrument section is labelled, with its slot, only on strips that can
//! host an instrument: instrument and MIDI tracks, and any strip already holding an instrument insert.

use egui::{Shape, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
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

/// A used instrument slot opens its plugin window on a click and its menu on a right-click; from the
/// keyboard, Shift+F10 or the Menu key opens that menu too, and Escape closes it with the slot
/// focused again, so the keys work a second time.
#[test]
fn an_instrument_slot_opens_its_menu_from_the_keyboard() {
    // The menu lists the built-in instruments under this entry.
    let search = "Built-in";
    for key in [(egui::Modifiers::SHIFT, egui::Key::F10), (egui::Modifiers::NONE, egui::Key::Menu)] {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"name": "Seq", "kind": "midi"})).unwrap();
        let seq = engine.session().tracks.iter().find(|t| t.name == "Seq").unwrap().id;
        // A built-in instrument: a click opens its plugin window, so its menu is a right-click or a key away.
        engine.execute("mix.instrument", &json!({"track": seq.0, "plugin": "sampler"})).unwrap();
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
        assert_eq!(
            h.state().ui.plugin_windows.len(),
            1,
            "{key:?}: a click after the keyboard's menu opens the plugin window: {}",
            h.state().ui.status
        );
        // And a right-click opens the menu at the pointer again.
        h.get_by_label_contains("Instrument for Seq").click_secondary();
        h.run_steps(3);
        assert!(h.query_by_label(search).is_some(), "{key:?}: a right-click after the keyboard's menu opens the menu");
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

/// Loading a preset from before presets described their audio asks, naming the sound this session has
/// under the preset's id. Use Sound gives it to the Sampler; Cancel leaves the Sampler empty.
#[test]
fn an_older_preset_asks_before_it_uses_a_sound_of_the_session() {
    use soundcraft_ui_egui::dialogs::Dialog;

    for accept in [true, false] {
        let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("older-preset-{accept}-{}.json", std::process::id()));
        let mut engine = soundcraft_engine::Engine::default();
        for name in ["Seq", "Dest"] {
            engine.execute("track.new", &json!({"name": name, "kind": "midi"})).unwrap();
        }
        let id = |e: &soundcraft_engine::Engine, n: &str| e.session().tracks.iter().find(|t| t.name == n).unwrap().id;
        let (seq, dest) = (id(&engine, "Seq"), id(&engine, "Dest"));
        let sample = |e: &soundcraft_engine::Engine, t| e.session().track(t).unwrap().instrument.as_ref().and_then(|i| i.sample);
        soundcraft_engine::io::load_sampler_bytes(&mut engine, seq, "kick.wav", &wav()).unwrap();
        engine.execute("track.save_preset", &json!({"path": path.to_string_lossy(), "track": seq.0})).unwrap();
        let mut old: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("sample");
        std::fs::write(&path, old.to_string()).unwrap();
        engine.execute("edit.select", &json!({"tracks": [dest.0]})).unwrap();
        let mut app = SoundApp::new(engine, None, Services::default());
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
        assert_eq!(sample(&h.state().engine, dest), None, "nothing plays before the answer");
        assert!(h.query_by_label_contains("“kick”").is_some(), "the question names the sound");
        h.get_by_label(if accept { "Use Sound" } else { "Cancel" }).click();
        h.run_steps(3);
        assert!(h.state().dialogs.open.is_none());
        let got = sample(&h.state().engine, dest);
        assert_eq!(got, if accept { sample(&h.state().engine, seq) } else { None });
        assert_eq!(h.state().ui.status.contains("load the sample again"), !accept, "{}", h.state().ui.status);
        let _ = std::fs::remove_file(&path);
    }
}

/// With several sounds under an older preset's ids, none is used until it is ticked, and only the ticked ones are.
#[test]
fn an_older_preset_with_several_sounds_uses_only_the_ticked_ones() {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("older-preset-two-{}.json", std::process::id()));
    let mut engine = soundcraft_engine::Engine::default();
    for name in ["Seq", "Dest"] {
        engine.execute("track.new", &json!({"name": name, "kind": "midi"})).unwrap();
    }
    let [seq, dest] = ["Seq", "Dest"].map(|n| engine.session().tracks.iter().find(|t| t.name == n).unwrap().id);
    let [kick, snare] = ["kick.wav", "snare.wav"].map(|name| {
        soundcraft_engine::io::load_sampler_bytes(&mut engine, seq, name, &wav()).unwrap();
        engine.session().track(seq).unwrap().instrument.as_ref().and_then(|i| i.sample).unwrap()
    });
    assert_ne!(kick, snare);
    // The instrument played the snare, a reverb in the first slot the kick.
    let mut reverb = Insert::new("ir_reverb");
    reverb.sample = Some(kick);
    engine.session_mut().track_mut(seq).unwrap().mixer.inserts[0] = Some(reverb);
    engine.execute("track.save_preset", &json!({"path": path.to_string_lossy(), "track": seq.0})).unwrap();
    let mut old: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for key in ["sample", "insert_samples"] {
        old.as_object_mut().unwrap().remove(key);
    }
    std::fs::write(&path, old.to_string()).unwrap();
    engine.execute("edit.select", &json!({"tracks": [dest.0]})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    assert!(app.dialogs.open_for_command(&app.engine, "track.load_preset"));
    let Some(soundcraft_ui_egui::dialogs::Dialog::PathPrompt { path: field, .. }) = app.dialogs.open.as_mut() else { panic!("asks for a path") };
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
    assert!(h.get_by_label("Use Sound").accesskit_node().is_disabled(), "nothing is chosen yet");
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "kick").click();
    h.run_steps(3);
    h.get_by_label("Use Sound").click();
    h.run_steps(3);
    let track = h.state().engine.session().track(dest).unwrap();
    assert_eq!(track.mixer.inserts[0].as_ref().and_then(|i| i.sample), Some(kick));
    assert_eq!(track.instrument.as_ref().and_then(|i| i.sample), None, "the snare wasn't ticked");
    assert!(h.state().dialogs.open.is_none());
    let _ = std::fs::remove_file(&path);
}

/// A tenth of a second of a 16-bit mono square wave.
fn wav() -> Vec<u8> {
    let data: Vec<u8> = (0..4_800).flat_map(|i| (if i / 50 % 2 == 0 { 8_000_i16 } else { -8_000 }).to_le_bytes()).collect();
    let size = u32::try_from(data.len()).unwrap();
    let mut out = b"RIFF".to_vec();
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    for v in [1_u16, 1] {
        out.extend(v.to_le_bytes());
    }
    for v in [48_000_u32, 96_000] {
        out.extend(v.to_le_bytes());
    }
    for v in [2_u16, 16] {
        out.extend(v.to_le_bytes());
    }
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    out.extend(data);
    out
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
