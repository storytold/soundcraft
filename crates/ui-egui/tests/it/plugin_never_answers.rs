//! A plugin that doesn't come back from giving its settings: the work is in a recovery copy meanwhile.

use serde_json::json;
use soundcraft_model::{ChannelFormat, Session, TrackKind, b64};
use soundcraft_ui_egui::{Services, SoundApp};
use std::time::Duration;

const PLUGIN: &str = "clap:org.soundcraft.test.gain";

/// (the plugin's gain, then its mode)
fn settings(gain: f64) -> Vec<u8> {
    [gain, 0.0].into_iter().flat_map(f64::to_le_bytes).collect()
}

/// A plugin that never came back in an earlier run isn't asked by Save, by moving it, or for a new track width: each goes
/// on with its last known settings and says so, until it is asked again.
#[test]
fn a_plugin_that_never_answered_is_left_alone_until_it_is_asked_again() {
    crate::track_preset_state::install_clap_fixture();
    let dir = std::env::temp_dir().join(format!("sc-left-alone-{}", std::process::id()));
    let root = dir.join("Autosave");
    std::fs::create_dir_all(&root).unwrap();
    // As the run that it held up leaves it.
    let saver = soundcraft_engine::autosave::Autosaver::with_answer_time(root.clone(), Duration::from_millis(1));
    let held = saver.watch(soundcraft_engine::Engine::default().session_arc(), None, None, Default::default());
    held.asking((soundcraft_model::TrackId(1), 0), PLUGIN, "Gain");
    while soundcraft_engine::autosave::unanswering(&root).is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(saver);

    let mut e = soundcraft_engine::Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": PLUGIN})).unwrap();
    e.execute("mix.insert_state", &json!({"track": t.0, "slot": 0, "state": b64::encode(&settings(2.0))})).unwrap();
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    // The session has older settings than the plugin plays with.
    e.session_mut().track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().set_state_bytes(&settings(0.5));
    let mut app = SoundApp::new(e, Some(player), Services::default());
    app.autosave_dir = Some(root.clone());
    let stored = |app: &SoundApp, slot: usize| app.engine.session().track(t).unwrap().mixer.inserts[slot].as_ref().unwrap().state_bytes().unwrap();

    let saved = app.run("session.save_as", json!({"path": dir.join("Song.scraft")})).unwrap();
    assert!(saved["unread_plugin_settings"].as_str().is_some_and(|s| s.contains("Vox")), "{saved}");
    assert!(app.ui.status.contains("Vox"), "{}", app.ui.status);
    assert_eq!(stored(&app, 0), settings(0.5), "kept, not emptied");

    let answer = app.run("window.plugin_ask_again", json!({"track": t.0, "slot": 0})).unwrap();
    assert_eq!(answer["answered"], true);
    assert_eq!(stored(&app, 0), settings(2.0));
    let saved = app.run("session.save", json!({})).unwrap();
    assert!(saved.get("unread_plugin_settings").is_none(), "{saved}");
    drop(app);
    assert!(soundcraft_engine::autosave::unanswering(&root).is_empty(), "asked in the next run too");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A new audio device makes the plugins again and the Bounce window renders them, both with settings that may be old.
#[test]
fn a_plugin_that_is_left_alone_is_named_after_a_reconnect_and_a_bounce() {
    crate::track_preset_state::install_clap_fixture();
    let dir = std::env::temp_dir().join(format!("sc-left-alone-named-{}", std::process::id()));
    let root = dir.join("Autosave");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("plugins-that-never-answer.json"), json!([PLUGIN]).to_string()).unwrap();
    let mut e = soundcraft_engine::demo::demo_engine();
    let t = e.session().track_by_name("Kick").unwrap().id;
    e.execute("mix.insert", &json!({"track": t.0, "slot": 4, "plugin": PLUGIN})).unwrap();
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    let mut app = SoundApp::new(e, Some(player), Services::default());
    app.autosave_dir = Some(root);
    let mut h = harness(app);
    h.step();
    h.state_mut().reconnect_audio();
    h.step();
    assert!(h.state().ui.status.contains("on Kick"), "{}", h.state().ui.status);
    h.state_mut().ui.status.clear();
    let out = dir.join("Mix.wav");
    assert!(soundcraft_ui_egui::bounce::start(h.state_mut(), &json!({"path": out, "start": 0, "end": 4800})));
    for _ in 0..500 {
        h.step();
        if h.state().bounce.is_none() {
            break;
        }
    }
    let said = &h.state().ui.status;
    assert!(out.exists() && said.contains("Mix.wav") && said.contains("on Kick"), "{said}");
    assert_eq!(said.matches("on Kick").count(), 1, "named once: {said}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn harness(app: SoundApp) -> egui_kittest::Harness<'static, SoundApp> {
    egui_kittest::Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(egui::vec2(1200.0, 800.0))
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        )
}

/// It is moved, and made again for a new track width, without being asked: neither can hang on it, and neither is refused
/// while nobody touched it.
#[test]
fn a_plugin_that_is_left_alone_can_be_moved_and_widened() {
    use egui_kittest::Harness;
    crate::track_preset_state::install_clap_fixture();
    let dir = std::env::temp_dir().join(format!("sc-left-alone-moved-{}", std::process::id()));
    let root = dir.join("Autosave");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("plugins-that-never-answer.json"), json!([PLUGIN]).to_string()).unwrap();
    let mut e = soundcraft_engine::Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": PLUGIN})).unwrap();
    e.execute("mix.insert_state", &json!({"track": t.0, "slot": 0, "state": b64::encode(&settings(2.0))})).unwrap();
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    e.session_mut().track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().set_state_bytes(&settings(0.5));
    let mut app = SoundApp::new(e, Some(player), Services::default());
    app.autosave_dir = Some(root);
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1200.0, 800.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.step();
    h.state_mut().run("track.change_width", json!({"track": t.0, "format": "stereo"})).unwrap();
    h.step();
    assert!(h.state().ui.status.contains("Vox"), "{}", h.state().ui.status);
    let live = h.state().player().unwrap().capture_states_of(&[(t, 0)]).pop().map(|s| s.2);
    assert_eq!(live, Some(settings(0.5)), "made again from what the session has");
    // Said once, however often the width changes.
    for format in ["mono", "stereo"] {
        h.state_mut().run("track.change_width", json!({"track": t.0, "format": format})).unwrap();
        h.step();
    }
    assert_eq!(h.state().ui.status.matches("Vox").count(), 1, "{}", h.state().ui.status);
    let moved = h.state_mut().run("mix.insert_move", json!({"track": t.0, "from": 0, "to": 1})).unwrap();
    assert!(moved["unread_plugin_settings"].is_string(), "{moved}");
    // Once its window was opened it can hold a preset that only it has: that isn't thrown away.
    h.step();
    let app = h.state_mut();
    app.player().unwrap().set_state_reader(t, 1, Box::new(|| Some(settings(2.0))));
    app.player().unwrap().set_editor(t, 1, Box::new(AlwaysChanging));
    app.player().unwrap().open_editor(t, 1).unwrap();
    for (id, params) in
        [("track.change_width", json!({"track": t.0, "format": "mono"})), ("mix.insert_move", json!({"track": t.0, "from": 1, "to": 2}))]
    {
        let refused = app.run(id, params.clone()).unwrap_err();
        assert!(refused.contains("Vox") && refused.contains("Ask Again"), "{refused}");
        assert_eq!(app.ui.status, refused);
    }
    assert_eq!(app.run("window.plugin_ask_again", json!({"track": t.0, "slot": 1})).unwrap()["answered"], true);
    app.run("track.change_width", json!({"track": t.0, "format": "mono"})).unwrap();
    let kept = app.engine.session().track(t).unwrap().mixer.inserts[1].as_ref().unwrap().state_bytes();
    assert_eq!(kept, Some(settings(2.0)), "the newest settings came along");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Save waits for a plugin, and a recovery copy is written beside the song meanwhile, naming the plugin. Once the plugin
/// answers, Save goes on as if nothing had been, and the copy is gone.
#[test]
fn a_save_held_up_by_a_plugin_has_a_recovery_copy_until_it_goes_on() {
    crate::track_preset_state::install_clap_fixture();
    let dir = std::env::temp_dir().join(format!("sc-held-up-{}", std::process::id()));
    let (root, song) = (dir.join("Autosave"), dir.join("Song.scraft"));
    std::fs::create_dir_all(&dir).unwrap();
    let mut e = soundcraft_engine::Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    for (slot, live) in [(0, 2.0), (1, 0.3125)] {
        e.execute("mix.insert", &json!({"track": t.0, "slot": slot, "plugin": PLUGIN})).unwrap();
        e.execute("mix.insert_state", &json!({"track": t.0, "slot": slot, "state": b64::encode(&settings(live))})).unwrap();
    }
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    // The session has older settings than the plugins play with.
    for insert in e.session_mut().track_mut(t).unwrap().mixer.inserts.iter_mut().flatten() {
        insert.set_state_bytes(&settings(0.5));
    }
    let mut app = SoundApp::new(e, Some(player), Services::default());
    app.autosave_dir = Some(root.clone());
    app.set_plugin_answer_time(Duration::from_millis(50));
    let stored = |s: &Session| s.track(t).unwrap().mixer.inserts.iter().flatten().map(|i| i.state_bytes().unwrap()).collect::<Vec<_>>();

    // The second plugin is held until the copy is there, and what is on the disk then has been looked at.
    let hold = std::env::temp_dir().join(format!("soundcraft-clap-hold-{}", std::process::id()));
    std::fs::write(&hold, "0.3125").unwrap();
    let looks = std::thread::spawn({
        let (root, song) = (root.clone(), song.clone());
        move || {
            let folders = || std::fs::read_dir(&root).into_iter().flatten().flatten().map(|d| d.path());
            let found = (0..4_000).find_map(|_| {
                std::thread::sleep(Duration::from_millis(5));
                let folder = folders().find(|d| d.join("unanswered-plugin.json").is_file())?;
                let named = std::fs::read_to_string(folder.join("unanswered-plugin.json")).ok()?;
                // (the name is there first, then the copy)
                let copy = Session::from_json(&std::fs::read_to_string(folder.join("session.scraft")).ok()?).ok()?;
                Some((named, copy, folder))
            });
            let saved = song.exists();
            std::fs::remove_file(hold).unwrap();
            (found, saved)
        }
    });
    app.run("session.save_as", json!({"path": song})).unwrap();
    let (found, saved) = looks.join().unwrap();
    let (named, copy, folder) = found.expect("a recovery copy");
    assert!(named.contains("Vox"), "{named}");
    let kept = stored(&copy);
    assert_eq!(kept[0], settings(2.0), "answered before the one that hangs");
    assert_eq!(kept[1], settings(0.5), "the last known settings, not none");
    assert!(!saved, "the song isn't written before every plugin has answered");

    let song = Session::from_json(&std::fs::read_to_string(&song).unwrap()).unwrap();
    assert_eq!(stored(&song), [settings(2.0), settings(0.3125)]);
    drop(app);
    // (one that only holds what the song holds isn't offered: the files themselves are gone)
    assert!(!folder.join("session.scraft").exists(), "the copy is still there");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Save in the question on the way out: the app doesn't go before it is seen that the song has the plugin's older settings.
#[test]
fn saving_on_the_way_out_shows_which_settings_are_older() {
    use egui_kittest::kittest::Queryable;
    crate::track_preset_state::install_clap_fixture();
    let dir = std::env::temp_dir().join(format!("sc-left-alone-quit-{}", std::process::id()));
    let root = dir.join("Autosave");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("plugins-that-never-answer.json"), json!([PLUGIN]).to_string()).unwrap();
    let mut e = soundcraft_engine::Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": PLUGIN})).unwrap();
    e.execute("session.save_as", &json!({"path": dir.join("Song.scraft")})).unwrap();
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    let mut app = SoundApp::new(e, Some(player), Services::default());
    app.autosave_dir = Some(root);
    let mut h = harness(app);
    h.step();
    let quit = |h: &mut egui_kittest::Harness<'static, SoundApp>| {
        h.state_mut().dialogs.open = Some(soundcraft_ui_egui::dialogs::Dialog::SaveChanges { then: ("app.quit".into(), json!({})) });
        h.step();
        h.step();
        h.get_by_label("Save").click();
        h.step();
        h.step();
    };
    h.state_mut().run("track.new", json!({})).unwrap();
    quit(&mut h);
    let app = h.state();
    assert!(!app.engine.is_dirty(), "it was saved");
    assert!(app.ui.status.contains("on Vox"), "{}", app.ui.status);
    assert!(!app.quit_requested, "it went before anyone could read it");
    h.state_mut().run("app.quit", json!({})).unwrap();
    assert!(h.state().quit_requested, "nothing holds it now");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Its window reports a change on every frame.
struct AlwaysChanging;

impl soundcraft_dsp::PluginEditor for AlwaysChanging {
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
    fn state_changed(&mut self) -> bool {
        true
    }
}

/// One frame of the window, which also takes what the plugins' windows report.
fn frame(h: &mut egui_kittest::Harness<'static, SoundApp>) {
    let ctx = h.ctx.clone();
    h.state_mut().raw_input_hook(&ctx, &mut egui::RawInput::default());
    h.step();
}

/// A session with `song`'s path (none: never saved) and a plugin on Vox that isn't asked and says all the time that it changed.
fn always_changing(dir: &std::path::Path, song: Option<&std::path::Path>) -> (egui_kittest::Harness<'static, SoundApp>, soundcraft_model::TrackId) {
    crate::track_preset_state::install_clap_fixture();
    let root = dir.join("Autosave");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("plugins-that-never-answer.json"), json!([PLUGIN]).to_string()).unwrap();
    let mut e = soundcraft_engine::Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": PLUGIN})).unwrap();
    if let Some(song) = song {
        e.execute("session.save_as", &json!({"path": song})).unwrap();
    }
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    player.set_editor(t, 0, Box::new(AlwaysChanging));
    let mut app = SoundApp::new(e, Some(player), Services::default());
    app.autosave_dir = Some(root);
    let mut h = harness(app);
    frame(&mut h);
    frame(&mut h);
    (h, t)
}

/// Closes with `then`, and Save in the question, which has to come.
fn close_and_save(h: &mut egui_kittest::Harness<'static, SoundApp>, then: &str, params: serde_json::Value) {
    use egui_kittest::kittest::Queryable;
    assert!(soundcraft_ui_egui::dialogs::ask_to_save(h.state_mut(), then, &params), "the session counts as changed");
    frame(h);
    frame(h);
    h.get_by_label("Save").click();
    frame(h);
    frame(h);
}

/// A plugin that is left alone and keeps saying that it changed makes the session changed again right after each save. Save
/// on the way out holds the session open once for it, and gets out the second time.
#[test]
fn saving_on_the_way_out_gets_out_with_a_plugin_that_keeps_changing() {
    let dir = std::env::temp_dir().join(format!("sc-left-alone-changing-{}", std::process::id()));
    let (mut h, _) = always_changing(&dir, Some(&dir.join("Song.scraft")));
    close_and_save(&mut h, "app.quit", json!({}));
    assert!(!h.state().quit_requested, "it went before anyone could read it");
    assert!(h.state().ui.status.contains("on Vox"), "{}", h.state().ui.status);
    close_and_save(&mut h, "app.quit", json!({}));
    assert!(h.state().quit_requested, "it asks again at every close");
    drop(h);

    // The same with another session opened instead.
    let (mut h, _) = always_changing(&dir, Some(&dir.join("Song 2.scraft")));
    let mut other = soundcraft_engine::Engine::default();
    other.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Other"));
    let path = dir.join("Other.scraft");
    other.execute("session.save_as", &json!({"path": path})).unwrap();
    for _ in 0..2 {
        close_and_save(&mut h, "session.open", json!({"path": path}));
    }
    for _ in 0..200 {
        frame(&mut h);
        std::thread::sleep(Duration::from_millis(5));
        if h.state().engine.session().track_by_name("Other").is_some() {
            break;
        }
    }
    assert!(h.state().engine.session().track_by_name("Other").is_some(), "{}", h.state().ui.status);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Save on the way out of a session that was never saved asks for a name. A command that names the plugin meanwhile has
/// saved nothing, and the close still waits for the save.
#[test]
fn a_command_during_save_as_does_not_say_the_session_was_saved() {
    let dir = std::env::temp_dir().join(format!("sc-left-alone-unsaved-{}", std::process::id()));
    let (mut h, t) = always_changing(&dir, None);
    close_and_save(&mut h, "app.quit", json!({}));
    assert_eq!(h.state().dialogs.open_name(), Some("path"));
    let moved = h.state_mut().run("mix.insert_move", json!({"track": t.0, "from": 0, "to": 1})).unwrap();
    let said = moved["unread_plugin_settings"].as_str().unwrap();
    assert!(said.contains("on Vox") && !said.contains("was saved"), "{said}");
    assert!(h.state().engine.path.is_none());
    frame(&mut h);
    // The save that is then made is the one that says it.
    let saved = h.state_mut().run("session.save_as", json!({"path": dir.join("Song.scraft")})).unwrap();
    assert!(saved["unread_plugin_settings"].as_str().unwrap().contains("was saved"), "{saved}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// With keyboard focus on `Ask Again` in an unanswering plugin's window, Space starts playback and does not ask
/// the plugin for its settings again.
#[test]
fn space_on_focused_ask_again_starts_playback_without_asking_the_plugin() {
    use egui_kittest::kittest::Queryable;
    crate::track_preset_state::install_clap_fixture();
    let dir = std::env::temp_dir().join(format!("sc-ask-again-space-{}", std::process::id()));
    let root = dir.join("Autosave");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("plugins-that-never-answer.json"), json!([PLUGIN]).to_string()).unwrap();
    let mut e = soundcraft_engine::Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": PLUGIN})).unwrap();
    e.execute("mix.insert_state", &json!({"track": t.0, "slot": 0, "state": b64::encode(&settings(2.0))})).unwrap();
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    // Session holds older settings so asking the plugin again would replace 0.5 with 2.0.
    e.session_mut().track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().set_state_bytes(&settings(0.5));
    let mut app = SoundApp::new(e, Some(player), Services::default());
    app.autosave_dir = Some(root);
    app.ui.plugin_windows.push((t, 0));
    let mut h = harness(app);
    h.run_steps(4);
    h.get_by_label("Ask Again").focus();
    h.run_steps(2);
    assert!(h.get_by_label("Ask Again").is_focused(), "Ask Again holds focus");
    assert!(!h.state().is_playing());
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    assert!(h.state().is_playing(), "Space starts playback when Ask Again has focus");
    assert!(h.query_by_label("Ask Again").is_some(), "plugin remains unanswering because Ask Again was not pressed");
    let stored = h.state().engine.session().track(t).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes().unwrap();
    assert_eq!(stored, settings(0.5), "plugin was not asked for its live settings");
    let _ = std::fs::remove_dir_all(&dir);
}
