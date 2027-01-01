//! Track > Freeze renders behind a progress window, and an edit that unfreezes a track says so.
use egui::accesskit::Toggled;
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::menus::invoke_menu;
use soundcraft_ui_egui::{Services, SoundApp};

/// A frame renders for a slice of wall-clock time, so a slow CPU needs many frames.
const MAX_FRAMES: usize = 100_000;

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("track.height", json!({"tracks": ["Kick"], "height": "medium"})).unwrap();
    app.run("edit.select", json!({"tracks": ["Kick", "Bass"]})).unwrap();
    shown(app)
}

fn shown(app: SoundApp) -> Harness<'static, SoundApp> {
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1400.0, 900.0))
        .with_max_steps(1_000)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    h
}

fn frozen(h: &Harness<'_, SoundApp>) -> Vec<String> {
    h.state().engine.session().tracks.iter().filter(|t| t.frozen).map(|t| t.name.clone()).collect()
}

fn freeze_from_menu(h: &mut Harness<'_, SoundApp>) {
    invoke_menu(h.state_mut(), "track.freeze", "Track > Freeze");
    h.run_steps(2);
    assert!(h.query_by_label_contains("Freezing").is_some(), "{}", h.state().ui.status);
    assert!(frozen(h).is_empty(), "nothing changes before all of it is rendered");
}

fn finish(h: &mut Harness<'_, SoundApp>) {
    let mut frames = 0;
    while h.query_by_label_contains("Freezing").is_some() {
        h.step();
        frames += 1;
        assert!(frames < MAX_FRAMES, "the freeze did not finish");
    }
    h.run_steps(3);
}

#[test]
fn freeze_shows_its_progress_and_is_one_undo_step() {
    let mut h = harness();
    freeze_from_menu(&mut h);
    for (id, params) in [("session.new", json!({})), ("track.freeze", json!({"tracks": ["Snare"], "value": true}))] {
        let refused = h.state_mut().run(id, params).unwrap_err();
        assert!(refused.contains("freeze"), "{refused}");
    }
    finish(&mut h);
    assert_eq!(frozen(&h).len(), 2, "{}", h.state().ui.status);
    assert_eq!(h.get_by_label("Freeze for Kick").accesskit_node().toggled(), Some(Toggled::True));

    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(frozen(&h).is_empty());
    h.state_mut().run("edit.redo", json!({})).unwrap();
    // Unfreezing renders nothing, so no window comes up.
    invoke_menu(h.state_mut(), "track.freeze", "Track > Freeze");
    assert!(frozen(&h).is_empty());

    // The track's own menu says what a click does, also with a track beside it that can't be frozen.
    let app = h.state_mut();
    app.run("track.new", json!({"kind": "vca", "name": "Group"})).unwrap();
    app.run("track.freeze", json!({"tracks": ["Kick"], "value": true})).unwrap();
    app.run("edit.select", json!({"tracks": ["Kick", "Group"]})).unwrap();
    h.run_steps(3);
    let kick = h.state().engine.session().track_by_name("Kick").unwrap().id;
    let row = h.state().edit_layout.rows.iter().find(|r| r.0 == kick.0).unwrap().1;
    let at = egui::pos2(row[0] + 60.0, row[1] + 10.0);
    h.hover_at(at);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
    }
    h.run_steps(3);
    assert!(h.query_by_label("Unfreeze").is_some());
}

#[test]
fn cancelling_a_freeze_leaves_the_session_as_it_was() {
    let mut h = harness();
    let before = h.state().engine.session_arc();
    freeze_from_menu(&mut h);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Freezing").is_none());
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().engine.session_arc()));
}

/// No command runs while a finished mix is being written, so a freeze that ended in that moment
/// would be lost: a bounce waits for the freeze, and a freeze, Unfreeze and Undo for the bounce.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_freeze_and_a_bounce_wait_for_each_other() {
    let dir = std::env::temp_dir().join(format!("soundcraft-freeze-beside-bounce-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mix = json!({"path": dir.join("Mix.wav"), "start": 0, "end": 1024});
    let mut h = harness();
    freeze_from_menu(&mut h);
    let app = h.state_mut();
    assert!(!soundcraft_ui_egui::bounce::start(app, &mix), "the Bounce dialog stays open");
    assert!(app.bounce.is_none() && app.ui.status.contains("freeze"), "{}", app.ui.status);
    finish(&mut h);
    assert_eq!(frozen(&h).len(), 2, "{}", h.state().ui.status);

    let app = h.state_mut();
    assert!(soundcraft_ui_egui::bounce::start(app, &mix));
    let before = app.engine.session_arc();
    // While it renders, the menu says what the freeze waits for.
    invoke_menu(app, "track.freeze", "Track > Freeze");
    assert!(app.ui.status.contains("bounce"), "{}", app.ui.status);
    let ctx = egui::Context::default();
    let mut frames = 0;
    while !app.bounce.as_ref().expect("the bounce goes on").is_publishing() {
        soundcraft_ui_egui::bounce::step(app, &ctx);
        frames += 1;
        assert!(frames < MAX_FRAMES, "the bounce did not reach its file");
    }
    for (id, params) in [
        ("track.freeze", json!({"tracks": ["Snare"], "value": true})),
        ("track.freeze", json!({"tracks": ["Kick"], "value": false})),
        ("edit.undo", json!({})),
    ] {
        let refused = app.run(id, params).unwrap_err();
        assert!(refused.contains("bounce"), "{id}: {refused}");
    }
    invoke_menu(app, "track.freeze", "Track > Freeze");
    assert!(std::sync::Arc::ptr_eq(&before, &app.engine.session_arc()), "nothing changed meanwhile");
    while h.state().bounce.is_some() {
        h.step();
        frames += 1;
        assert!(frames < MAX_FRAMES, "the bounce did not finish");
    }
    assert!(dir.join("Mix.wav").exists(), "{}", h.state().ui.status);
    // The refused ones left nothing behind: one Undo takes the freeze back, and Redo returns it.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(frozen(&h).is_empty());
    h.state_mut().run("edit.redo", json!({})).unwrap();
    assert_eq!(frozen(&h).len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_edit_that_unfreezes_a_track_says_which() {
    let mut h = harness();
    freeze_from_menu(&mut h);
    finish(&mut h);
    h.state_mut().run("mix.volume", json!({"track": "Kick", "db": -3.0})).unwrap();
    h.run_steps(2);
    assert_eq!(frozen(&h).len(), 2);
    let clip = h.state().engine.session().track_by_name("Kick").unwrap().clips()[0].id;
    h.state_mut().run("clip.gain", json!({"clips": [clip], "db": -6.0})).unwrap();
    h.run_steps(2);
    assert_eq!(frozen(&h), ["Bass"]);
    assert!(h.state().ui.status.contains("Kick"), "{}", h.state().ui.status);
}

/// A plugin editor that opens and reports `edits` when it is polled.
struct Editor {
    open: bool,
    edits: Vec<(String, f32)>,
}

impl soundcraft_dsp::PluginEditor for Editor {
    fn open(&mut self) -> Result<(), String> {
        self.open = true;
        Ok(())
    }
    fn close(&mut self) {
        self.open = false;
    }
    fn is_open(&self) -> bool {
        self.open
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        std::mem::take(&mut self.edits)
    }
    fn state_changed(&mut self) -> bool {
        false
    }
}

/// The demo with the test gain on Kick and Snare, set up further by `set_up`, saved and opened again
/// in an app that has a real player.
fn opened(name: &str, set_up: impl Fn(&mut soundcraft_engine::Engine)) -> SoundApp {
    crate::track_preset_state::install_clap_fixture();
    let dir = std::env::temp_dir().join(format!("soundcraft-freeze-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Song.scraft").to_string_lossy().into_owned();
    let state: Vec<u8> = [0.5f64, 0.0].into_iter().flat_map(f64::to_le_bytes).collect();
    let mut e = soundcraft_engine::demo::demo_engine();
    for track in ["Kick", "Snare"] {
        e.execute("mix.insert", &json!({"track": track, "slot": "a", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
        e.execute("mix.insert_state", &json!({"track": track, "slot": "a", "state": soundcraft_model::b64::encode(&state)})).unwrap();
    }
    set_up(&mut e);
    e.execute("session.save_as", &json!({"path": path})).unwrap();
    let e = soundcraft_engine::Engine::default();
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    let mut app = SoundApp::new(e, Some(player), Services::default());
    app.run("session.open", json!({"path": path})).unwrap();
    to_player(&app);
    let _ = std::fs::remove_dir_all(&dir);
    app
}

fn to_player(app: &SoundApp) {
    app.player().unwrap().update_session(app.engine.session_arc(), app.engine.state_generations());
}

fn is_frozen(app: &SoundApp, name: &str) -> bool {
    app.engine.session().track_by_name(name).unwrap().frozen
}

/// What the plugin on `name` gives when its state is read next.
fn gives(app: &SoundApp, name: &str, state: Option<&'static str>) {
    let id = app.engine.session().track_by_name(name).unwrap().id;
    app.player().unwrap().set_state_reader(id, 0, Box::new(move || state.map(|s| s.as_bytes().to_vec())));
}

fn report(app: &SoundApp, name: &str, edits: Vec<(String, f32)>) {
    let id = app.engine.session().track_by_name(name).unwrap().id;
    app.player().unwrap().set_editor(id, 0, Box::new(Editor { open: false, edits }));
}

fn freeze(e: &mut soundcraft_engine::Engine, tracks: &[&str]) {
    e.execute("track.freeze", &json!({"tracks": tracks, "value": true})).unwrap();
}

/// Some plugins write the settings they were given differently once they loaded them, and report
/// values nobody changed.
#[test]
fn only_a_change_somebody_made_in_a_plugin_unfreezes_its_track() {
    let mut app = opened("rewrite", |e| {
        e.execute("mix.insert", &json!({"track": "Bass", "slot": "a", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
        e.execute("track.group", &json!({"tracks": ["Kick", "Snare", "Bass"], "attributes": ["insert_a_controls"]})).unwrap();
        freeze(e, &["Kick", "Snare"]);
    });
    let kick = app.engine.session().track_by_name("Kick").unwrap().clone();
    assert!(is_frozen(&app, "Kick"));
    gives(&app, "Kick", Some("the same, written differently"));
    app.capture_plugin_states();
    let stored = app.engine.session().track(kick.id).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes();
    assert_eq!(stored.as_deref(), Some(&b"the same, written differently"[..]));
    assert!(is_frozen(&app, "Kick"), "the plugin wrote its own settings differently");

    app.run("clip.gain", json!({"clips": [kick.clips()[0].id], "db": -6.0})).unwrap();
    assert!(!is_frozen(&app, "Kick"));
    app.run("edit.undo", json!({})).unwrap();
    app.capture_plugin_states();
    assert!(is_frozen(&app, "Kick"), "undo brings the freeze back");

    // A value reported with no editor open, polled in a frame.
    report(&app, "Kick", vec![("7".into(), 0.5001)]);
    app.player().unwrap().value_set(kick.id, 0);
    let mut h = Harness::new_ui_state(
        |ui, app: &mut SoundApp| {
            // (the editors are read once per frame of the host)
            app.raw_input_hook(ui.ctx(), &mut egui::RawInput::default());
            app.logic(ui.ctx());
        },
        app,
    );
    h.run_steps(2);
    let app = h.state_mut();
    let params = &app.engine.session().track(kick.id).unwrap().mixer.inserts[0].as_ref().unwrap().params;
    assert_eq!(params.get("7"), Some(&0.5001));
    assert!(is_frozen(app, "Kick") && is_frozen(app, "Snare"), "nobody moved that knob");
    let linked = app.engine.session().track_by_name("Bass").unwrap().mixer.inserts[0].as_ref().unwrap().params.get("7").copied();
    assert_eq!(linked, Some(0.5001), "a track of the group that isn't frozen follows");

    // Only looked at: it wrote its settings in yet another way since the last read.
    gives(app, "Kick", Some("the same, a third way"));
    app.player().unwrap().open_editor(kick.id, 0).unwrap();
    app.capture_plugin_states();
    assert!(is_frozen(app, "Kick"), "opening its editor changes nothing");
    gives(app, "Kick", Some("another sound"));
    app.capture_plugin_states();
    assert!(!is_frozen(app, "Kick"), "changed in its editor");
}

/// Save Copy, a bounce and stems work on a copy of the song, which must stay frozen where the song does.
#[test]
fn a_saved_copy_is_frozen_where_the_song_is() {
    let mut app = opened("copy", |e| freeze(e, &["Kick", "Snare"]));
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let dir = std::env::temp_dir().join(format!("soundcraft-freeze-copies-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let in_copy = |app: &mut SoundApp, name: &str| {
        let path = dir.join(name).join("Copy.scraft");
        std::fs::create_dir_all(dir.join(name)).unwrap();
        app.run("session.save_copy", json!({"path": path})).unwrap();
        let mut copy = soundcraft_engine::Engine::default();
        copy.execute("session.open", &json!({"path": path})).unwrap();
        ["Kick", "Snare"].map(|t| copy.session().track_by_name(t).unwrap().frozen)
    };
    gives(&app, "Kick", Some("the same, written differently"));
    report(&app, "Snare", vec![("7".into(), 0.5001)]);
    assert_eq!(in_copy(&mut app, "untouched"), [true, true], "nobody changed anything");

    report(&app, "Kick", Vec::new());
    app.player().unwrap().open_editor(kick, 0).unwrap();
    app.capture_plugin_states();
    assert_eq!(in_copy(&mut app, "looked at"), [true, true], "opening its editor changes nothing");
    gives(&app, "Kick", Some("another sound"));
    assert_eq!(in_copy(&mut app, "changed"), [false, true], "the render holds the sound from before");
    assert!(is_frozen(&app, "Kick"), "a copy leaves the song as it is");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_change_that_could_not_be_read_at_first_still_unfreezes() {
    let mut app = opened("unread", |e| freeze(e, &["Kick"]));
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    report(&app, "Kick", Vec::new());
    app.player().unwrap().open_editor(kick, 0).unwrap();
    app.player().unwrap().close_editor(kick, 0);
    gives(&app, "Kick", None);
    app.run("track.freeze", json!({"tracks": ["Snare"]})).unwrap();
    // A new render of it would hold the sound from before.
    app.run("track.freeze", json!({"tracks": ["Kick"], "value": false})).unwrap();
    let refused = app.run("track.freeze", json!({"tracks": ["Kick"]})).unwrap_err();
    assert!(refused.contains("Kick") && !is_frozen(&app, "Kick"), "{refused}");
    app.run("edit.undo", json!({})).unwrap();
    assert!(is_frozen(&app, "Kick"));
    gives(&app, "Kick", Some("another sound"));
    app.capture_plugin_states();
    assert!(!is_frozen(&app, "Kick"));

    // Also when a frozen return holds its sound already.
    let mut app = opened("fed", |e| freeze(e, &["Verb"]));
    let snare = app.engine.session().track_by_name("Snare").unwrap().id;
    report(&app, "Snare", Vec::new());
    app.player().unwrap().open_editor(snare, 0).unwrap();
    app.player().unwrap().close_editor(snare, 0);
    gives(&app, "Snare", None);
    app.run("track.freeze", json!({"tracks": ["Snare"]})).unwrap_err();
    assert!(!is_frozen(&app, "Snare"));
}

/// A plugin that never came back when it was asked for its settings isn't asked again: its track is frozen with the last
/// known ones, and the reply says so. Trying again would never help.
#[test]
fn a_track_is_frozen_with_the_last_known_settings_of_a_plugin_that_is_not_asked() {
    let root = std::env::temp_dir().join(format!("soundcraft-freeze-not-asked-autosave-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("plugins-that-never-answer.json"), json!(["clap:org.soundcraft.test.gain"]).to_string()).unwrap();
    let mut app = opened("not-asked", |_| ());
    app.autosave_dir = Some(root.clone());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    report(&app, "Kick", Vec::new());
    app.player().unwrap().open_editor(kick, 0).unwrap();
    app.player().unwrap().close_editor(kick, 0);
    let reply = app.run("track.freeze", json!({"tracks": ["Kick"]})).unwrap();
    assert!(is_frozen(&app, "Kick"));
    assert!(reply["unread_plugin_settings"].as_str().is_some_and(|said| said.contains("Kick")), "{reply}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Opening a window on a frozen track asks the plugin for its settings, to tell a later edit from none. One that isn't
/// asked any more would hold SoundCraft up there, in the very window that has Ask Again.
#[test]
fn a_plugin_that_is_not_asked_can_have_its_window_opened_on_a_frozen_track() {
    let root = std::env::temp_dir().join(format!("soundcraft-freeze-window-autosave-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("plugins-that-never-answer.json"), json!(["clap:org.soundcraft.test.gain"]).to_string()).unwrap();
    let mut app = opened("not-asked-window", |e| freeze(e, &["Kick"]));
    app.autosave_dir = Some(root.clone());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    // (the first read looks up who isn't to be asked, as sending the opened session does)
    app.run("session.save_copy", json!({"path": root.join("Copy.scraft")})).unwrap();
    report(&app, "Kick", Vec::new());
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let count = std::sync::Arc::clone(&asked);
    let read = move || {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(b"new".to_vec())
    };
    app.player().unwrap().set_state_reader(kick, 0, Box::new(read));
    app.player().unwrap().open_editor(kick, 0).unwrap();
    assert_eq!(asked.load(std::sync::atomic::Ordering::Relaxed), 0);
    // Ask Again does ask it, and what it changed meanwhile isn't in the render.
    assert_eq!(app.run("window.plugin_ask_again", json!({"track": kick.0, "slot": 0})).unwrap()["answered"], true);
    assert!(!is_frozen(&app, "Kick"));
    let _ = std::fs::remove_dir_all(&root);
}

/// The song of [`opened`] in a window. Its plugins aren't asked for their settings, but a second one on Kick is.
fn with_one_not_asked(name: &str) -> (std::path::PathBuf, Harness<'static, SoundApp>) {
    let root = std::env::temp_dir().join(format!("soundcraft-freeze-{name}-autosave-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("plugins-that-never-answer.json"), json!(["clap:org.soundcraft.test.gain"]).to_string()).unwrap();
    let mut app = opened(name, |e| {
        let state: Vec<u8> = [1.0f64, 0.0].into_iter().flat_map(f64::to_le_bytes).collect();
        e.execute("mix.insert", &json!({"track": "Kick", "slot": "b", "plugin": "clap:org.soundcraft.test.reporter"})).unwrap();
        e.execute("mix.insert_state", &json!({"track": "Kick", "slot": "b", "state": soundcraft_model::b64::encode(&state)})).unwrap();
    });
    app.autosave_dir = Some(root.clone());
    app.run("edit.select", json!({"tracks": ["Kick"]})).unwrap();
    (root, shown(app))
}

/// Track > Freeze renders over many frames: what it says at the end names the plugins it rendered with older settings.
#[test]
fn a_freeze_from_the_menu_says_at_its_end_which_plugins_were_not_asked() {
    let (root, mut h) = with_one_not_asked("not-asked-menu");
    freeze_from_menu(&mut h);
    finish(&mut h);
    let said = &h.state().ui.status;
    assert_eq!(frozen(&h), ["Kick"], "{said}");
    assert!(said.starts_with("Frozen tracks: 1") && said.contains("on Kick"), "{said}");
    // The app first: it can still write an autosave.
    drop(h);
    let _ = std::fs::remove_dir_all(&root);
}

/// A width change refused for another plugin made nothing again, so nothing is as last saved.
#[test]
fn a_refused_width_change_says_nothing_of_a_plugin_that_is_not_asked() {
    let (root, mut h) = with_one_not_asked("not-asked-width");
    let kick = h.state().engine.session().track_by_name("Kick").unwrap().id;
    h.state().player().unwrap().set_state_reader(kick, 1, Box::new(|| None));
    let refused = h.state_mut().run("track.change_width", json!({"tracks": [kick.0], "format": "stereo"})).unwrap_err();
    h.run_steps(2);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(h.state().ui.status, refused);
}

#[test]
fn once_a_freeze_took_what_a_closed_editor_left_a_rewrite_is_no_change() {
    let mut app = opened("taken", |_| ());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    report(&app, "Kick", Vec::new());
    app.player().unwrap().open_editor(kick, 0).unwrap();
    app.player().unwrap().close_editor(kick, 0);
    gives(&app, "Kick", Some("another sound"));
    app.run("track.freeze", json!({"tracks": ["Kick"]})).unwrap();
    gives(&app, "Kick", Some("that sound, written differently"));
    app.capture_plugin_states();
    assert!(is_frozen(&app, "Kick"));
}

/// Not every plugin says that something in its editor changed.
#[test]
fn a_change_is_taken_when_the_editor_is_closed_and_unfreeze_never_freezes_again() {
    let app = opened("closed", |e| freeze(e, &["Kick", "Snare"]));
    let id = |app: &SoundApp, name: &str| app.engine.session().track_by_name(name).unwrap().id;
    report(&app, "Kick", Vec::new());
    report(&app, "Snare", Vec::new());
    let mut h = Harness::new_ui_state(
        |ui, app: &mut SoundApp| {
            app.raw_input_hook(ui.ctx(), &mut egui::RawInput::default());
            app.logic(ui.ctx());
        },
        app,
    );
    let app = h.state_mut();
    for name in ["Kick", "Snare"] {
        let id = id(app, name);
        app.player().unwrap().open_editor(id, 0).unwrap();
    }
    gives(app, "Kick", Some("another sound"));
    gives(app, "Snare", Some("another sound"));
    let kick = id(app, "Kick");
    app.player().unwrap().close_editor(kick, 0);
    // It can't give its state at first.
    gives(app, "Kick", None);
    h.run_steps(1);
    gives(h.state(), "Kick", Some("another sound"));
    h.run_steps(2);
    let app = h.state_mut();
    assert!(!is_frozen(app, "Kick"));
    assert!(is_frozen(app, "Snare"), "its editor is still open, and it reported nothing");
    let r = app.run("track.freeze", json!({"tracks": ["Snare"]})).unwrap();
    assert_eq!(r["value"], false);
    assert!(!is_frozen(app, "Snare"));
}

#[test]
fn a_look_at_a_plugin_that_feeds_a_frozen_folder_does_not_unfreeze_it() {
    let mut app = opened("feeder", |e| {
        e.execute("track.new", &json!({"kind": "folder", "name": "Drums"})).unwrap();
        e.execute("track.move_to_folder", &json!({"tracks": ["Kick"], "folder": "Drums"})).unwrap();
        freeze(e, &["Drums"]);
    });
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    gives(&app, "Kick", Some("the same, written differently"));
    report(&app, "Kick", Vec::new());
    app.player().unwrap().open_editor(kick, 0).unwrap();
    app.capture_plugin_states();
    assert!(is_frozen(&app, "Drums"));
    gives(&app, "Kick", Some("another sound"));
    app.capture_plugin_states();
    assert!(!is_frozen(&app, "Drums"));
}

/// A keyboard's program changes and controllers reach the plugins of a track that hears it.
#[test]
fn a_plugin_changed_from_a_midi_input_unfreezes_its_track() {
    let mut app = opened("midi", |e| {
        let keys = e.session().tracks.iter().find(|t| t.instrument.is_some() && !t.clips().is_empty()).unwrap().id;
        e.execute("track.rename", &json!({"track": keys, "name": "Played"})).unwrap();
        e.execute("mix.insert", &json!({"track": keys, "slot": "a", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
        freeze(e, &["Played"]);
    });
    assert!(is_frozen(&app, "Played"));
    for on in [true, false] {
        app.run("mix.record_arm", json!({"tracks": ["Played"], "value": on})).unwrap();
        to_player(&app);
    }
    gives(&app, "Played", Some("another program"));
    app.capture_plugin_states();
    assert!(!is_frozen(&app, "Played"));
}

/// Undo past the plugin's own step and back makes it again from what that step stored.
#[test]
fn a_plugin_made_again_from_an_older_step_does_not_keep_a_later_freeze() {
    let mut app = opened("again", |_| {});
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let state = |app: &SoundApp| app.engine.session().track(kick).unwrap().mixer.inserts[1].as_ref().and_then(|i| i.state_bytes());
    app.run("mix.insert", json!({"track": "Kick", "slot": "b", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    to_player(&app);
    app.capture_plugin_states();
    let first = state(&app);
    assert!(first.is_some());
    app.run("track.color", json!({"tracks": ["Snare"], "color": [17, 34, 51]})).unwrap();
    // Another preset, chosen in the plugin's own window.
    let p = app.player().unwrap();
    p.set_editor(kick, 1, Box::new(Editor { open: false, edits: Vec::new() }));
    p.open_editor(kick, 1).unwrap();
    p.set_state_reader(kick, 1, Box::new(|| Some(b"another preset".to_vec())));
    app.capture_plugin_states();
    assert_eq!(state(&app).as_deref(), Some(&b"another preset"[..]));
    app.player().unwrap().close_editor(kick, 1);
    app.run("track.freeze", json!({"tracks": ["Kick"], "value": true})).unwrap();
    assert!(is_frozen(&app, "Kick"));
    for id in ["edit.undo", "edit.undo", "edit.undo", "edit.redo", "edit.redo", "edit.redo"] {
        app.run(id, json!({})).unwrap();
        to_player(&app);
    }
    app.capture_plugin_states();
    assert_eq!(state(&app), first, "the plugin was made again from its first settings");
    assert!(!is_frozen(&app, "Kick"), "its render has the other preset");
}

/// An editor whose plugin writes its state as `writes` once its window opened.
struct Rewrites {
    editor: Editor,
    state: std::sync::Arc<std::sync::Mutex<&'static str>>,
    writes: &'static str,
}

impl soundcraft_dsp::PluginEditor for Rewrites {
    fn open(&mut self) -> Result<(), String> {
        *self.state.lock().unwrap() = self.writes;
        self.editor.open()
    }
    fn close(&mut self) {
        self.editor.close();
    }
    fn is_open(&self) -> bool {
        self.editor.is_open()
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        self.editor.idle()
    }
    fn state_changed(&mut self) -> bool {
        false
    }
}

/// Some plugins write their settings differently once their window was open.
#[test]
fn looking_at_a_plugin_keeps_its_track_frozen_and_a_preset_picked_there_does_not() {
    let mut app = opened("looked", |e| freeze(e, &["Kick"]));
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let state = std::sync::Arc::new(std::sync::Mutex::new("as it was loaded"));
    let read = std::sync::Arc::clone(&state);
    let player = app.player().unwrap();
    player.set_state_reader(kick, 0, Box::new(move || Some(read.lock().unwrap().as_bytes().to_vec())));
    let editor =
        Rewrites { editor: Editor { open: false, edits: Vec::new() }, state: std::sync::Arc::clone(&state), writes: "the same, with a window" };
    player.set_editor(kick, 0, Box::new(editor));

    player.open_editor(kick, 0).unwrap();
    player.close_editor(kick, 0);
    app.capture_plugin_states();
    let stored = app.engine.session().track(kick).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes();
    assert_eq!(stored.as_deref(), Some(&b"the same, with a window"[..]));
    assert!(is_frozen(&app, "Kick"), "it was only looked at");

    // A preset picked in the window that is still loading when the window is closed.
    let mut h = Harness::new_ui_state(
        |ui, app: &mut SoundApp| {
            app.raw_input_hook(ui.ctx(), &mut egui::RawInput::default());
            app.logic(ui.ctx());
        },
        app,
    );
    let player = h.state().player().unwrap();
    player.open_editor(kick, 0).unwrap();
    player.close_editor(kick, 0);
    h.run_steps(2);
    assert!(is_frozen(h.state(), "Kick"));
    *state.lock().unwrap() = "another preset";
    h.state_mut().capture_plugin_states();
    assert!(!is_frozen(h.state(), "Kick"), "the preset sounds different");
    h.run_steps(1);
    let status = &h.state().ui.status;
    assert!(status.contains("Kick") && status.contains("its own window"), "{status}");
}

/// A preset picked on one track can still be loading while another track is frozen or unfrozen.
#[test]
fn freezing_or_unfreezing_another_track_does_not_hide_a_late_change() {
    for (name, before, value) in [("freeze-other", &["Kick"][..], true), ("unfreeze-other", &["Kick", "Snare"][..], false)] {
        let mut app = opened(name, |e| freeze(e, before));
        let kick = app.engine.session().track_by_name("Kick").unwrap().id;
        let state = std::sync::Arc::new(std::sync::Mutex::new("a preset"));
        let read = std::sync::Arc::clone(&state);
        let player = app.player().unwrap();
        player.set_state_reader(kick, 0, Box::new(move || Some(read.lock().unwrap().as_bytes().to_vec())));
        player.set_editor(kick, 0, Box::new(Editor { open: false, edits: Vec::new() }));
        player.open_editor(kick, 0).unwrap();
        player.close_editor(kick, 0);
        app.capture_plugin_states();

        app.run("track.freeze", json!({"tracks": ["Snare"], "value": value})).unwrap();
        assert!(is_frozen(&app, "Kick") && is_frozen(&app, "Snare") == value);
        *state.lock().unwrap() = "another preset";
        app.capture_plugin_states();
        assert!(!is_frozen(&app, "Kick"), "{name}: its render has the other preset");
    }
}

/// The same with a track whose freeze is undone and comes back with Undo.
#[test]
fn a_late_change_counts_for_a_freeze_that_comes_back() {
    let mut app = opened("late-undo", |e| freeze(e, &["Kick"]));
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let state = std::sync::Arc::new(std::sync::Mutex::new("a preset"));
    let read = std::sync::Arc::clone(&state);
    let player = app.player().unwrap();
    player.set_state_reader(kick, 0, Box::new(move || Some(read.lock().unwrap().as_bytes().to_vec())));
    player.set_editor(kick, 0, Box::new(Editor { open: false, edits: Vec::new() }));
    app.capture_plugin_states();
    app.run("track.freeze", json!({"tracks": ["Kick"], "value": false})).unwrap();
    let player = app.player().unwrap();
    player.open_editor(kick, 0).unwrap();
    player.close_editor(kick, 0);
    app.run("track.freeze", json!({"tracks": ["Snare"], "value": true})).unwrap();
    *state.lock().unwrap() = "another preset";
    app.capture_plugin_states();
    app.run("edit.undo", json!({})).unwrap();
    app.run("edit.undo", json!({})).unwrap();
    assert!(!is_frozen(&app, "Kick"), "its render has the other preset");
}
