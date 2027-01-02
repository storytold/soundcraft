//! A session that is opened brings the settings of its hosted plugins with it.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_engine::autosave::{Autosaver, recover};
use soundcraft_model::{AutoParam, Insert, b64};
use soundcraft_playback::Player;
use soundcraft_ui_egui::{Services, SoundApp};

/// The test CLAP gain's state: its gain, then its mode, as little-endian f64s.
fn gain_state(gain: f64) -> Vec<u8> {
    [gain, 0.0].into_iter().flat_map(f64::to_le_bytes).collect()
}

/// The app with a real player, and two sessions saved in `dir`: the gain plugin in the same slot of the same track, at
/// 0.5 in the first and at 1.5 in the second.
fn two_sessions(dir: &std::path::Path) -> (SoundApp, [String; 2]) {
    two_sessions_with(dir, |e, gain| {
        e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap();
        e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
        // Its Gain parameter with it, as in a saved session: once it plays, the plugin gets the parameters stored beside
        // its state, and the default there would replace the gain of the state.
        let state = json!({"track": "Vox", "slot": "a", "state": b64::encode(&gain_state(gain)), "params": {"7": gain}});
        e.execute("mix.insert_state", &state).unwrap();
    })
}

/// The app with a real player, and two sessions saved in `dir`, as `set_up` makes them for 0.5 and for 1.5.
fn two_sessions_with(dir: &std::path::Path, set_up: impl Fn(&mut Engine, f64)) -> (SoundApp, [String; 2]) {
    crate::track_preset_state::install_clap_fixture();
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let paths = [("First", 0.5), ("Second", 1.5)].map(|(name, value)| {
        let mut e = Engine::default();
        set_up(&mut e, value);
        let path = dir.join(format!("{name}.scraft")).to_string_lossy().into_owned();
        e.execute("session.save_as", &json!({"path": path})).unwrap();
        path
    });
    let e = Engine::default();
    let player = Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    (SoundApp::new(e, Some(player), Services::default()), paths)
}

/// What the app does each frame after a document change: hand the session to the player.
fn next_frame(app: &SoundApp) {
    app.player().unwrap().update_session(app.engine.session_arc(), app.engine.state_generations());
}

/// The settings of the live plugin.
fn live(app: &SoundApp) -> Vec<u8> {
    let mut states = app.player().unwrap().capture_states();
    assert_eq!(states.len(), 1);
    states.remove(0).2
}

/// The settings a save would write.
fn stored(app: &SoundApp) -> Option<Vec<u8>> {
    app.engine.session().tracks[0].mixer.inserts[0].as_ref()?.state_bytes()
}

#[test]
fn a_session_opened_after_another_plays_and_saves_its_own_plugin_settings() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-{}", std::process::id()));
    let (mut app, [first, second]) = two_sessions(&dir);
    for (path, gain) in [(&first, 0.5), (&second, 1.5), (&first, 0.5)] {
        app.run("session.open", json!({"path": path})).unwrap();
        next_frame(&app);
        assert_eq!(live(&app), gain_state(gain), "the plugin plays with the settings in {path}");
        app.capture_plugin_states();
        assert_eq!(stored(&app), Some(gain_state(gain)));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A save can come before the frame that hands the player the session (#3036).
#[test]
fn a_save_right_after_a_session_is_opened_keeps_its_plugin_settings() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-save-{}", std::process::id()));
    let (mut app, [first, second]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    app.run("session.open", json!({"path": second})).unwrap();
    app.run("session.save", json!({})).unwrap();
    assert_eq!(stored(&app), Some(gain_state(1.5)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same for unsaved work that an earlier run left behind.
#[test]
fn a_session_recovered_after_another_was_open_keeps_its_plugin_settings() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-recover-{}", std::process::id()));
    let (mut app, [first, second]) = two_sessions(&dir);
    let mut lost = Engine::default();
    lost.execute("session.open", &json!({"path": second})).unwrap();
    let autosaves = dir.join("Autosave");
    Autosaver::new(autosaves.clone()).write(lost.session_arc(), None, None);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    crate::unsaved_work::recover_in(&mut app, &autosaves);
    app.capture_plugin_states();
    assert_eq!(stored(&app), Some(gain_state(1.5)), "{}", app.ui.status);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reverting_a_session_brings_back_its_plugin_settings() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-revert-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    // The plugin's settings were changed in its own editor.
    let vox = app.engine.session().tracks[0].id;
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(gain_state(1.5))));
    app.capture_plugin_states();
    assert_eq!(stored(&app), Some(gain_state(1.5)));
    app.run("session.revert", json!({"replace": true})).unwrap();
    next_frame(&app);
    assert_eq!(live(&app), gain_state(0.5));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An editor that reports one edit.
struct OneEdit(Option<(String, f32)>);

impl soundcraft_dsp::PluginEditor for OneEdit {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        false
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        self.0.take().into_iter().collect()
    }
}

/// The editor of the session before can report its last edit when the next session is open already.
#[test]
fn an_edit_in_an_instrument_of_the_session_before_stays_out_of_the_session_opened() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-edit-{}", std::process::id()));
    let (mut app, [first, second]) = two_sessions_with(&dir, |e, volume| {
        e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap();
        e.execute("mix.instrument", &json!({"track": "Keys", "plugin": "clap:org.soundcraft.test.synth"})).unwrap();
        e.execute("mix.insert_params", &json!({"track": "Keys", "slot": "instrument", "params": {"12": volume}})).unwrap();
    });
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    let keys = app.engine.session().tracks[0].id;
    app.player().unwrap().set_editor(keys, soundcraft_mix::INSTRUMENT_SLOT, Box::new(OneEdit(Some(("12".into(), 1.0)))));
    app.run("session.open", json!({"path": second})).unwrap();
    // The frame that polls the editors and then hands the player the session.
    let mut h = egui_kittest::Harness::new_ui_state(|ui, app: &mut SoundApp| app.logic(ui.ctx()), app);
    h.run_steps(2);
    let app = h.state_mut();
    app.capture_plugin_states();
    assert_eq!(app.engine.session().tracks[0].instrument.as_ref().unwrap().params.get("12"), Some(&1.5));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A plugin that saves a setting another way than it takes it (the gain's mode B) sounds the same
/// after its session was saved and opened again: once it played with the stored values, its state
/// holds them, and they are not sent on top.
#[test]
fn a_plugin_sounds_the_same_after_its_session_is_opened_again() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-sound-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions_with(&dir, |e, gain| {
        e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap();
        let params = json!({"7": gain, "3": 1.0});
        e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "clap:org.soundcraft.test.gain", "params": params})).unwrap();
    });
    // Its gain as it plays, from the state of an instance made for a bounce: half of it.
    let plays = |app: &SoundApp| {
        let ins = app.engine.session().tracks[0].mixer.inserts[0].clone().unwrap();
        ins.state_bytes().map(|s| 2.0 * f64::from_le_bytes(s[..8].try_into().unwrap()))
    };
    let holds = |app: &SoundApp| {
        let s = app.engine.session();
        soundcraft_mix::settled_values(s, s.tracks[0].id, 0).len() == 2
    };
    app.run("session.open", json!({"path": first})).unwrap();
    for _ in 0..2 {
        next_frame(&app);
        app.player().unwrap().play(0, None, None);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !holds(&app) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
            app.capture_plugin_states();
        }
        assert!(holds(&app), "the state goes with the values stored");
        assert_eq!(plays(&app), Some(0.5));
        app.player().unwrap().stop();
        app.run("session.save", json!({})).unwrap();
        assert!(!app.engine.is_dirty());
        app.run("session.open", json!({"path": first})).unwrap();
        assert!(holds(&app), "also in the file");
    }
    next_frame(&app);
    app.player().unwrap().play(0, None, None);
    std::thread::sleep(std::time::Duration::from_millis(300));
    app.capture_plugin_states();
    assert_eq!(plays(&app), Some(0.5), "nothing was sent on top");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A knob turn taken back need not leave a plugin with exactly the settings it had. Undo of the width change before it
/// still brings those back, and leaves Redo alone. A width changed by hand goes on from the settings of now.
#[test]
fn undo_of_a_width_change_brings_back_the_plugin_settings_from_before_it() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-width-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    let vox = app.engine.session().tracks[0].id;
    let plays = |app: &SoundApp, gain| app.player().unwrap().set_state_reader(vox, 0, Box::new(move || Some(gain_state(gain))));
    // Settings the session doesn't know of yet.
    plays(&app, 1.5);
    app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).unwrap();
    next_frame(&app);
    assert_eq!(live(&app), gain_state(1.5), "by hand");
    app.run("mix.insert_param", json!({"track": "Vox", "slot": "a", "param": "7", "value": 0.75})).unwrap();
    next_frame(&app);
    app.run("edit.undo", json!({})).unwrap();
    next_frame(&app);
    plays(&app, 1.25);
    app.run("edit.undo", json!({})).unwrap();
    next_frame(&app);
    assert_eq!(live(&app), gain_state(1.5), "Undo");
    plays(&app, 1.25);
    app.run("edit.redo", json!({})).unwrap();
    next_frame(&app);
    assert_eq!(live(&app), gain_state(1.5), "Redo");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Settings changed in the plugin's own window after a width change, with a fader move in between.
#[test]
fn redo_past_a_width_change_brings_back_the_settings_made_after_it() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-redo-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    let vox = app.engine.session().tracks[0].id;
    app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).unwrap();
    next_frame(&app);
    app.run("mix.volume", json!({"track": "Vox", "db": -3.0})).unwrap();
    next_frame(&app);
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(gain_state(1.5))));
    app.run("session.save", json!({})).unwrap();
    assert_eq!(stored(&app), Some(gain_state(1.5)));
    for id in ["edit.undo", "edit.undo", "edit.redo", "edit.redo"] {
        app.run(id, json!({})).unwrap();
        next_frame(&app);
    }
    app.run("session.save", json!({})).unwrap();
    assert_eq!(stored(&app), Some(gain_state(1.5)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A knob turned in the plugin's own window changes the session's parameter as well as the plugin's settings.
#[test]
fn redo_past_a_width_change_brings_back_a_knob_turned_after_it() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-knob-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    let vox = app.engine.session().tracks[0].id;
    app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).unwrap();
    next_frame(&app);
    app.run("mix.volume", json!({"track": "Vox", "db": -3.0})).unwrap();
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(gain_state(1.5))));
    let before = app.engine.session().tracks[0].mixer.inserts[0].as_ref().unwrap().params["7"];
    app.run("mix.insert_param", json!({"track": "Vox", "slot": "a", "param": "Gain", "value": 1.5})).unwrap();
    next_frame(&app);
    app.run("session.save", json!({})).unwrap();
    for id in ["edit.undo", "edit.undo", "edit.undo", "edit.redo", "edit.redo"] {
        app.run(id, json!({})).unwrap();
        next_frame(&app);
    }
    assert_eq!(live(&app), gain_state(0.5), "the knob is not turned yet");
    app.run("edit.redo", json!({})).unwrap();
    next_frame(&app);
    assert_eq!(live(&app), gain_state(1.5));
    app.run("session.save", json!({})).unwrap();
    assert_eq!(stored(&app), Some(gain_state(1.5)));
    // Undo of the knob keeps the plugin and turns its knob back to the value the session has for it.
    let made = app.player().unwrap().state_generation(vox, 0);
    app.run("edit.undo", json!({})).unwrap();
    next_frame(&app);
    assert_eq!(app.engine.session().tracks[0].mixer.inserts[0].as_ref().unwrap().params["7"], before);
    assert_eq!(app.player().unwrap().state_generation(vox, 0), made);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Nor does a save write the settings the plugin refused.
#[test]
fn a_plugin_that_refuses_its_own_settings_at_another_width_goes_back_to_the_stored_ones() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-refused-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    let mut h = egui_kittest::Harness::new_ui_state(|ui, app: &mut SoundApp| app.logic(ui.ctx()), app);
    h.run_steps(2);
    let app = h.state_mut();
    let vox = app.engine.session().tracks[0].id;
    let refused = vec![0xff; 16];
    let reads = refused.clone();
    app.player().unwrap().set_state_reader(vox, 0, Box::new(move || Some(reads.clone())));
    app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).unwrap();
    assert_eq!(stored(app), Some(refused), "read before the change");
    h.run_steps(2);
    let app = h.state_mut();
    assert_eq!(live(app), gain_state(0.5));
    app.run("session.save", json!({})).unwrap();
    assert_eq!(stored(app), Some(gain_state(0.5)));
    app.run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(live(h.state()), gain_state(0.5), "Undo");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Another width change since doesn't lose the settings the plugin takes, as far back as Undo goes.
#[test]
fn undo_past_two_width_changes_goes_back_to_the_settings_the_plugin_takes() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-refused-twice-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    let mut h = egui_kittest::Harness::new_ui_state(|ui, app: &mut SoundApp| app.logic(ui.ctx()), app);
    h.run_steps(2);
    let vox = h.state().engine.session().tracks[0].id;
    for (format, reads) in [("mono", vec![0xff; 16]), ("stereo", gain_state(1.5))] {
        let app = h.state_mut();
        app.player().unwrap().set_state_reader(vox, 0, Box::new(move || Some(reads.clone())));
        app.run("track.change_width", json!({"tracks": ["Vox"], "format": format})).unwrap();
        h.run_steps(2);
    }
    assert_eq!(live(h.state()), gain_state(1.5));
    for undone in [gain_state(1.5), gain_state(0.5)] {
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(2);
        assert_eq!(live(h.state()), undone);
    }
    h.state_mut().run("session.save", json!({})).unwrap();
    assert_eq!(stored(h.state()), Some(gain_state(0.5)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A width change that was refused because of one plugin has already stored the settings of another.
#[test]
fn a_width_change_tried_again_still_goes_back_to_the_settings_the_plugin_takes() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-again-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    app.run("mix.insert", json!({"track": "Vox", "slot": "b", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    let mut h = egui_kittest::Harness::new_ui_state(|ui, app: &mut SoundApp| app.logic(ui.ctx()), app);
    h.run_steps(2);
    let app = h.state_mut();
    let vox = app.engine.session().tracks[0].id;
    let player = app.player().unwrap();
    player.set_state_reader(vox, 0, Box::new(|| Some(vec![0xff; 16])));
    player.set_state_reader(vox, 1, Box::new(|| Some(vec![0; b64::MAX_DECODED_BYTES + 3])));
    assert!(app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).is_err());
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(vec![0xfe; 16])));
    app.player().unwrap().set_state_reader(vox, 1, Box::new(|| Some(gain_state(1.5))));
    app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).unwrap();
    h.run_steps(2);
    let states = h.state().player().unwrap().capture_states();
    assert_eq!(states.into_iter().map(|(_, slot, state)| (slot, state)).collect::<Vec<_>>(), [(0, gain_state(0.5)), (1, gain_state(1.5))]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_width_change_waits_for_plugin_settings_that_can_be_stored() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-large-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    let vox = app.engine.session().tracks[0].id;
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(vec![0; b64::MAX_DECODED_BYTES + 3])));
    let before = app.engine.session_arc();
    assert!(app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).is_err());
    assert_eq!(app.engine.session().tracks, before.tracks);
    assert!(!app.ui.status.is_empty());
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(gain_state(1.5))));
    app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).unwrap();
    next_frame(&app);
    assert_eq!(live(&app), gain_state(1.5));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A track changed to mono and a knob turned on it, with the plugin's own window at `mode` from before the knob: a choice
/// there that is no parameter, like an impulse response. Then both steps are taken back and done again. `known` is
/// whether the session has a value for the knob before that.
fn width_and_knob_and_back(dir: &std::path::Path, mode: f64, save: bool, known: bool) -> (SoundApp, soundcraft_model::TrackId) {
    let (mut app, [first, _]) = two_sessions(dir);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    let vox = app.engine.session().tracks[0].id;
    if !known {
        app.engine.session_mut().track_mut(vox).unwrap().mixer.inserts[0].as_mut().unwrap().params.clear();
    }
    app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).unwrap();
    next_frame(&app);
    window_at(&app, vox, 0.5, mode);
    app.run("mix.insert_param", json!({"track": "Vox", "slot": "a", "param": "7", "value": 1.5})).unwrap();
    next_frame(&app);
    window_at(&app, vox, 1.5, mode);
    if save {
        app.run("session.save", json!({})).unwrap();
    }
    for id in ["edit.undo", "edit.undo", "edit.redo", "edit.redo"] {
        app.run(id, json!({})).unwrap();
        next_frame(&app);
    }
    (app, vox)
}

fn window_at(app: &SoundApp, vox: soundcraft_model::TrackId, gain: f64, mode: f64) {
    app.player().unwrap().set_state_reader(vox, 0, Box::new(move || Some([gain, mode].into_iter().flat_map(f64::to_le_bytes).collect())));
}

#[test]
fn a_choice_in_the_plugins_window_before_a_knob_comes_back_with_redo() {
    let dir = std::env::temp_dir().join(format!("soundcraft-plugin-window-before-{}", std::process::id()));
    let (app, _) = width_and_knob_and_back(&dir, 1.0, false, true);
    assert_eq!(live(&app)[8..], 1.0f64.to_le_bytes());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_choice_in_the_plugins_window_after_redo_stays_when_the_knob_is_undone() {
    let dir = std::env::temp_dir().join(format!("soundcraft-plugin-window-after-{}", std::process::id()));
    let (mut app, vox) = width_and_knob_and_back(&dir, 0.0, true, true);
    window_at(&app, vox, 1.5, 1.0);
    app.run("edit.undo", json!({})).unwrap();
    next_frame(&app);
    assert_eq!(live(&app)[8..], 1.0f64.to_le_bytes());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The session has no earlier value for the knob, so only the earlier settings turn it back: the choice made since goes
/// with that step, and Redo brings both back.
#[test]
fn a_choice_in_the_plugins_window_comes_back_with_the_first_turn_of_a_knob() {
    let dir = std::env::temp_dir().join(format!("soundcraft-plugin-window-first-turn-{}", std::process::id()));
    let (mut app, vox) = width_and_knob_and_back(&dir, 0.0, true, false);
    window_at(&app, vox, 1.5, 1.0);
    app.run("edit.undo", json!({})).unwrap();
    next_frame(&app);
    assert_eq!(live(&app), gain_state(0.5));
    app.run("edit.redo", json!({})).unwrap();
    next_frame(&app);
    assert_eq!(live(&app), [1.5f64, 1.0].into_iter().flat_map(f64::to_le_bytes).collect::<Vec<_>>());
    let _ = std::fs::remove_dir_all(&dir);
}

/// As above, with a fader moved after the knob and nothing saved: Redo brings the choice back, and the fader's step keeps it.
#[test]
fn a_choice_in_the_plugins_window_stays_with_the_steps_after_the_knob() {
    let dir = std::env::temp_dir().join(format!("soundcraft-plugin-window-steps-after-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    let vox = app.engine.session().tracks[0].id;
    app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).unwrap();
    next_frame(&app);
    window_at(&app, vox, 0.5, 1.0);
    app.run("mix.insert_param", json!({"track": "Vox", "slot": "a", "param": "7", "value": 1.5})).unwrap();
    next_frame(&app);
    window_at(&app, vox, 1.5, 1.0);
    app.run("mix.volume", json!({"track": "Vox", "db": -3.0})).unwrap();
    next_frame(&app);
    for id in ["edit.undo", "edit.undo", "edit.undo", "edit.redo", "edit.redo", "edit.redo"] {
        app.run(id, json!({})).unwrap();
        next_frame(&app);
    }
    assert_eq!(live(&app)[8..], 1.0f64.to_le_bytes());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A plugin whose settings can't be read would go on with older ones at the new width.
#[test]
fn a_width_change_waits_for_plugin_settings_that_can_be_read() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-width-unread-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    let vox = app.engine.session().tracks[0].id;
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| None));
    let before = app.engine.session_arc();
    assert!(app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).is_err());
    assert_eq!(app.engine.session().tracks, before.tracks);
    assert!(!app.ui.status.is_empty() && app.ui.announcement == app.ui.status, "screen readers hear why");
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(gain_state(1.5))));
    app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).unwrap();
    next_frame(&app);
    assert_eq!(live(&app), gain_state(1.5));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A plugin that never gives its settings, and has none in the session, has none to lose.
#[test]
fn a_plugin_that_never_gives_its_settings_does_not_hold_a_width_change_back() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-never-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    app.run("mix.insert", json!({"track": "Vox", "slot": "b", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    next_frame(&app);
    let vox = app.engine.session().tracks[0].id;
    let player = app.player().unwrap();
    player.set_state_reader(vox, 0, Box::new(|| Some(gain_state(1.5))));
    player.set_state_reader(vox, 1, Box::new(|| None));
    assert_eq!(app.engine.session().tracks[0].mixer.inserts[1].as_ref().unwrap().state_bytes(), None);
    app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).unwrap();
    next_frame(&app);
    assert_eq!(app.engine.session().tracks[0].format, soundcraft_model::ChannelFormat::Mono);
    let beside = app.player().unwrap().capture_states().into_iter().find(|(_, slot, _)| *slot == 0).unwrap();
    assert_eq!(beside.2, gain_state(1.5), "the plugin beside it keeps its settings");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Another plugin's settings can hold back a plugin that would make a mono aux stereo. Tried again after a knob was turned,
/// it still leaves the first plugin with settings it takes.
#[test]
fn a_plugin_put_on_a_mono_aux_again_still_goes_back_to_the_settings_the_others_take() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-widened-again-{}", std::process::id()));
    let inserted = json!({"track": "Verb", "slot": "c", "plugin": "plate_reverb"});
    let dragged = json!({"track": "Other", "slot": "a", "to_track": "Verb", "to_slot": "c"});
    for (id, params) in [("mix.insert", inserted), ("mix.insert_transfer", dragged)] {
        let (mut app, [first, _]) = two_sessions_with(&dir, |e, gain| {
            e.execute("track.new", &json!({"name": "Verb", "kind": "aux", "format": "mono"})).unwrap();
            for slot in ["a", "b"] {
                e.execute("mix.insert", &json!({"track": "Verb", "slot": slot, "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
                e.execute("mix.insert_state", &json!({"track": "Verb", "slot": slot, "state": b64::encode(&gain_state(gain))})).unwrap();
            }
            e.execute("track.new", &json!({"name": "Other", "kind": "aux", "format": "stereo"})).unwrap();
            e.execute("mix.insert", &json!({"track": "Other", "slot": "a", "plugin": "plate_reverb"})).unwrap();
        });
        app.run("session.open", json!({"path": first})).unwrap();
        let mut h = egui_kittest::Harness::new_ui_state(|ui, app: &mut SoundApp| app.logic(ui.ctx()), app);
        h.run_steps(2);
        let app = h.state_mut();
        let verb = app.engine.session().tracks[0].id;
        app.player().unwrap().set_state_reader(verb, 0, Box::new(|| Some(vec![0xff; 16])));
        app.player().unwrap().set_state_reader(verb, 1, Box::new(|| None));
        assert!(app.run(id, params.clone()).is_err(), "{id}");
        app.player().unwrap().set_state_reader(verb, 0, Box::new(|| Some(vec![0xfe; 16])));
        app.player().unwrap().set_state_reader(verb, 1, Box::new(|| Some(gain_state(1.5))));
        app.run(id, params).unwrap();
        h.run_steps(2);
        let states = h.state().player().unwrap().capture_states();
        assert_eq!(
            states.into_iter().map(|(_, slot, state)| (slot, state)).collect::<Vec<_>>(),
            [(0, gain_state(0.5)), (1, gain_state(1.5))],
            "{id}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A failed output takes no session and makes no plugin again, so a refusal from before it says nothing about the
/// settings the session holds since.
#[test]
fn plugin_settings_stay_in_the_session_while_the_output_has_failed() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-failed-output-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    let mut h = egui_kittest::Harness::new_ui_state(|ui, app: &mut SoundApp| app.logic(ui.ctx()), app);
    h.run_steps(2);
    let vox = h.state().engine.session().tracks[0].id;
    for (format, gain) in [("mono", 1.0), ("stereo", 1.5)] {
        let app = h.state_mut();
        app.player().unwrap().set_state_reader(vox, 0, Box::new(move || Some(gain_state(gain))));
        app.run("track.change_width", json!({"tracks": ["Vox"], "format": format})).unwrap();
        h.run_steps(2);
    }
    assert_eq!(stored(h.state()), Some(gain_state(1.5)));
    let player = h.state().player().unwrap();
    player.set_state_refused(vox, 0);
    player.fail_output();
    for _ in 0..2 {
        h.state_mut().run("track.new", json!({"kind": "audio"})).unwrap();
        h.run_steps(2);
        assert_eq!(stored(h.state()), Some(gain_state(1.5)));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A plugin that makes a mono aux stereo has the aux's other plugins made again, as a width change does.
#[test]
fn a_plugin_that_refuses_its_own_settings_on_a_widened_aux_goes_back_to_the_stored_ones() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-widened-{}", std::process::id()));
    let inserted = json!({"track": "Verb", "slot": "b", "plugin": "plate_reverb"});
    let dragged = json!({"track": "Other", "slot": "a", "to_track": "Verb", "to_slot": "b"});
    for (id, params) in [("mix.insert", inserted), ("mix.insert_transfer", dragged)] {
        let (mut app, [first, _]) = two_sessions_with(&dir, |e, gain| {
            e.execute("track.new", &json!({"name": "Verb", "kind": "aux", "format": "mono"})).unwrap();
            e.execute("mix.insert", &json!({"track": "Verb", "slot": "a", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
            e.execute("mix.insert_state", &json!({"track": "Verb", "slot": "a", "state": b64::encode(&gain_state(gain))})).unwrap();
            e.execute("track.new", &json!({"name": "Other", "kind": "aux", "format": "stereo"})).unwrap();
            e.execute("mix.insert", &json!({"track": "Other", "slot": "a", "plugin": "plate_reverb"})).unwrap();
        });
        app.run("session.open", json!({"path": first})).unwrap();
        let mut h = egui_kittest::Harness::new_ui_state(|ui, app: &mut SoundApp| app.logic(ui.ctx()), app);
        h.run_steps(2);
        let app = h.state_mut();
        let verb = app.engine.session().tracks[0].id;
        let mono = app.engine.session().tracks[0].format;
        app.player().unwrap().set_state_reader(verb, 0, Box::new(|| Some(vec![0xff; 16])));
        app.run(id, params).unwrap();
        assert_ne!(app.engine.session().tracks[0].format, mono, "the reverb made the aux stereo");
        h.run_steps(2);
        assert_eq!(live(h.state()), gain_state(0.5), "{id}");
        h.state_mut().run("session.save", json!({})).unwrap();
        assert_eq!(stored(h.state()), Some(gain_state(0.5)), "{id}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// An instrument has a stereo output on a mono track too, so it plays on, with settings it can't give or wouldn't take back.
#[test]
fn a_midi_tracks_instrument_plays_on_when_the_track_gets_another_width() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-instrument-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions_with(&dir, |e, gain| {
        e.execute("track.new", &json!({"name": "Keys", "kind": "midi", "format": "mono"})).unwrap();
        // The gain stands in for an instrument that gives its settings.
        let keys = e.session().tracks[0].id;
        e.session_mut().track_mut(keys).unwrap().instrument = Some(soundcraft_model::Insert::new("clap:org.soundcraft.test.gain"));
        e.execute("mix.insert_state", &json!({"track": "Keys", "slot": "instrument", "state": b64::encode(&gain_state(gain))})).unwrap();
    });
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    let keys = app.engine.session().tracks[0].id;
    for (format, given) in [("stereo", None), ("mono", Some(vec![0xff; 16]))] {
        let reader = given.clone();
        app.player().unwrap().set_state_reader(keys, soundcraft_mix::INSTRUMENT_SLOT, Box::new(move || reader.clone()));
        app.run("track.change_width", json!({"tracks": ["Keys"], "format": format})).unwrap();
        next_frame(&app);
        // Made again, it would answer with the settings it was made from.
        let live = app.player().unwrap().capture_states().pop().map(|s| s.2);
        assert_eq!(live, given, "{format}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The app with the first session open and its plugin silent when asked for its settings.
fn with_a_silent_plugin(dir: &std::path::Path) -> SoundApp {
    let (mut app, [first, _]) = two_sessions(dir);
    app.run("session.open", json!({"path": first})).unwrap();
    next_frame(&app);
    let vox = app.engine.session().tracks[0].id;
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| None));
    app
}

/// The status line says that the plugin on Vox was saved with older settings.
fn told(app: &SoundApp) -> bool {
    app.ui.status.contains("could not be read") && app.ui.status.contains("on Vox")
}

#[test]
fn every_save_says_which_plugin_did_not_hand_over_its_settings() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-unread-{}", std::process::id()));
    let mut app = with_a_silent_plugin(&dir);
    for (id, params) in [
        ("session.save", json!({})),
        ("session.save_as", json!({"path": dir.join("As.scraft")})),
        ("session.save_copy", json!({"path": dir.join("Copy.scraft")})),
        ("session.save_template", json!({"path": dir.join("Template.scraft")})),
    ] {
        app.ui.status.clear();
        app.ui.announcement.clear();
        let reply = app.run(id, params).unwrap();
        assert!(told(&app), "{id}: {:?}", app.ui.status);
        assert_eq!(app.ui.announcement, app.ui.status, "{id}: a screen reader hears it");
        assert_eq!(reply["unread_plugins"][0]["track"], "Vox", "{id}: {reply}");
        assert!(reply["warning"].as_str().is_some_and(|w| w.contains("on Vox")), "{id}: {reply}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same gain in two strips and the Master. The selected strip need not be the
/// first one requested by a preset, and its Master goes into a session but not a preset.
fn saving_tracks(unread: &[&str]) -> SoundApp {
    crate::track_preset_state::install_clap_fixture();
    let mut e = Engine::default();
    for (name, kind) in [("Vox", "audio"), ("Keys", "audio"), ("Main", "master")] {
        e.execute("track.new", &json!({"name": name, "kind": kind, "format": "stereo"})).unwrap();
        e.execute("mix.insert", &json!({"track": name, "slot": "a", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    }
    e.execute("edit.select", &json!({"tracks": ["Vox"]})).unwrap();
    let player = Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    for name in unread {
        let id = e.session().track_by_name(name).unwrap().id;
        player.set_state_reader(id, 0, Box::new(|| None));
    }
    SoundApp::new(e, Some(player), Services::default())
}

#[test]
fn an_unread_plugin_outside_the_file_causes_no_save_warning() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = saving_tracks(&["Keys"]);
    for (id, params) in [
        ("track.save_preset", json!({"path": dir.path().join("Vox.json"), "tracks": ["Vox", "Keys"]})),
        ("file.export_selected_tracks_as_session", json!({"path": dir.path().join("Vox.scraft")})),
        ("track.commit", json!({"tracks": ["Vox"]})),
    ] {
        let reply = app.run(id, params).unwrap();
        assert!(reply.get("unread_plugins").is_none() && reply.get("warning").is_none(), "{id}: {reply}");
        assert!(!app.ui.status.contains("on Keys") && !app.ui.announcement.contains("on Keys"), "{id}");
    }
}

#[test]
fn unread_plugins_match_the_tracks_written_by_each_save() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = saving_tracks(&["Vox", "Keys", "Main"]);
    let preset = dir.path().join("Keys.json");
    let export = dir.path().join("Keys.scraft");
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    for (id, params, names) in [
        ("track.save_preset", json!({"path": preset, "tracks": ["Keys", "Vox"]}), &["Keys"][..]),
        ("file.export_selected_tracks_as_session", json!({"path": export, "tracks": [keys.0]}), &["Keys", "Main"]),
        ("session.save_as", json!({"path": dir.path().join("All.scraft")}), &["Keys", "Main", "Vox"]),
    ] {
        app.ui.status.clear();
        app.ui.announcement.clear();
        let reply = app.run(id, params).unwrap();
        let mut warned: Vec<_> = reply["unread_plugins"].as_array().unwrap().iter().map(|p| p["track"].as_str().unwrap()).collect();
        warned.sort_unstable();
        assert_eq!(warned, names, "{id}");
        for name in ["Vox", "Keys", "Main"] {
            let label = format!("on {name}");
            assert_eq!(reply["warning"].as_str().unwrap().contains(&label), names.contains(&name), "{id}: {reply}");
            assert_eq!(app.ui.status.contains(&label), names.contains(&name), "{id}: {}", app.ui.status);
        }
        assert_eq!(app.ui.status, app.ui.announcement, "{id}");
    }
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(preset).unwrap()).unwrap();
    assert_eq!(saved["name"], "Keys");
    let mut reopened = Engine::default();
    reopened.execute("session.open", &json!({"path": export})).unwrap();
    let mut tracks: Vec<_> = reopened.session().tracks.iter().map(|t| t.name.as_str()).collect();
    tracks.sort_unstable();
    assert_eq!(tracks, ["Keys", "Main"]);
}

#[test]
fn a_save_that_reads_the_settings_takes_the_note_away() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-reread-{}", std::process::id()));
    let mut app = with_a_silent_plugin(&dir);
    app.run("session.save", json!({})).unwrap();
    assert!(told(&app));
    let vox = app.engine.session().tracks[0].id;
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(gain_state(1.5))));
    let reply = app.run("session.save", json!({})).unwrap();
    assert!(app.ui.status.is_empty(), "{:?}", app.ui.status);
    assert!(reply.get("unread_plugins").is_none() && reply.get("warning").is_none(), "{reply}");
    // Another message isn't the note's to clear.
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| None));
    app.run("session.save", json!({})).unwrap();
    app.ui.status = "Something else".into();
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(gain_state(1.5))));
    app.run("session.save", json!({})).unwrap();
    assert_eq!(app.ui.status, "Something else");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The note is about the session that was saved: it goes with it, and another message stays.
#[test]
fn the_note_goes_with_its_session() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-gone-{}", std::process::id()));
    for (id, params) in [("session.close", json!({})), ("session.new", json!({"sample_rate": 48000}))] {
        for other in [None, Some("Something else")] {
            let mut app = with_a_silent_plugin(&dir);
            app.run("session.save", json!({})).unwrap();
            assert!(told(&app), "{id}: {:?}", app.ui.status);
            if let Some(other) = other {
                app.ui.status = other.into();
            }
            app.run(id, params.clone()).unwrap();
            assert!(!told(&app), "{id}: {:?}", app.ui.status);
            assert!(other.is_none_or(|other| app.ui.status == other), "{id}: {:?}", app.ui.status);
            drop(app);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

/// The save dialog closes and the window draws on: nothing puts another message over the note.
#[test]
fn the_note_stays_after_the_save_dialog_closes() {
    use soundcraft_ui_egui::dialogs::Dialog;
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-note-{}", std::process::id()));
    for id in ["session.save_as", "session.save_copy"] {
        let mut app = with_a_silent_plugin(&dir);
        soundcraft_ui_egui::menus::invoke_menu(&mut app, id, "");
        let Some(Dialog::PathPrompt { path, .. }) = &mut app.dialogs.open else { panic!("no save prompt: {:?}", app.dialogs.open) };
        *path = dir.join("Dialog.scraft").to_string_lossy().into_owned();
        let mut h = egui_kittest::Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(3);
        h.key_press(egui::Key::Enter);
        h.run_steps(20);
        assert!(h.state().dialogs.open.is_none(), "{id}: {:?}", h.state().dialogs.open);
        assert!(dir.join("Dialog.scraft").exists(), "{id}");
        assert!(told(h.state()), "{id}: {:?}", h.state().ui.status);
        drop(h);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Play hands the player a changed session before the frame does. When the output fails right after, the settings the
/// plugin refused there are still taken back.
#[test]
fn settings_refused_at_play_are_taken_back_when_the_output_fails_right_after() {
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-play-{}", std::process::id()));
    let (mut app, [first, _]) = two_sessions(&dir);
    app.run("session.open", json!({"path": first})).unwrap();
    let mut h = egui_kittest::Harness::new_ui_state(|ui, app: &mut SoundApp| app.logic(ui.ctx()), app);
    h.run_steps(2);
    let app = h.state_mut();
    let vox = app.engine.session().tracks[0].id;
    let before = stored(app);
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(vec![0xff; 16])));
    app.run("track.change_width", json!({"tracks": ["Vox"], "format": "mono"})).unwrap();
    app.play_from_selection();
    app.player().unwrap().fail_output();
    h.run_steps(2);
    h.state_mut().run("session.save", json!({})).unwrap();
    assert_eq!(stored(h.state()), before);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A plugin this computer can't load (removed, or its file is broken) is only silent: saving the session here, or
/// recovering it after a crash, keeps its settings for the day the plugin is back.
#[test]
fn a_plugin_that_cannot_be_loaded_keeps_its_settings() {
    crate::track_preset_state::install_clap_fixture();
    let dir = std::env::temp_dir().join(format!("soundcraft-session-plugin-states-missing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut e = Engine::default();
    e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap();
    let mut missing = Insert::new("clap:org.soundcraft.test.not-installed");
    missing.params.insert("7".into(), 0.25);
    missing.preset = "Warm".into();
    missing.set_state_bytes(b"what the plugin saved");
    let lanes = [1, soundcraft_model::INSTRUMENT_AUTO_SLOT].map(|slot| AutoParam::Plugin { slot, param: "7".into() });
    let track = &mut e.session_mut().tracks[0];
    track.instrument = Some(missing.clone());
    // Beside one that loads, whose settings are read from the live plugin at every save.
    track.mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.gain"));
    track.mixer.inserts[1] = Some(missing.clone());
    for lane in &lanes {
        track.lane_mut(lane).set_point(480, 0.75);
    }
    let path = dir.join("Song.scraft").to_string_lossy().into_owned();
    e.execute("session.save_as", &json!({"path": path})).unwrap();

    let e = Engine::default();
    let player = Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    let mut app = SoundApp::new(e, Some(player), Services::default());
    app.run("session.open", json!({"path": path})).unwrap();
    next_frame(&app);
    app.run("mix.volume", json!({"track": "Keys", "db": -6})).unwrap();
    next_frame(&app);
    app.run("session.save", json!({})).unwrap();
    assert!(stored(&app).is_some(), "the plugin that loads was read");

    let mut saved = Engine::default();
    saved.execute("session.open", &json!({"path": path})).unwrap();
    app.run("mix.volume", json!({"track": "Keys", "db": -9})).unwrap();
    app.capture_plugin_states();
    // A recovery copy is offered when it is newer than the session file, and both can be written in one clock tick.
    let earlier = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(earlier).unwrap();
    let autosaves = dir.join("Autosave");
    Autosaver::new(autosaves.clone()).write(app.engine.session_arc(), Some(path), None);
    let mut recovered = Engine::default();
    crate::unsaved_work::recover_with(&autosaves, |left| recover(&mut recovered, left).map(|_| ()).map_err(|e| e.to_string()));
    for (what, e) in [("saved", saved), ("recovered", recovered)] {
        let track = &e.session().tracks[0];
        for (place, found) in [("insert", &track.mixer.inserts[1]), ("instrument", &track.instrument)] {
            assert_eq!(serde_json::to_value(found).unwrap(), serde_json::to_value(&missing).unwrap(), "{what}, {place}");
        }
        for lane in &lanes {
            let points = track.lane(lane).map(|l| l.points.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>());
            assert_eq!(points, Some(vec![(480, 0.75)]), "{what}: its automation ({lane:?})");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The loudest sample of a 32-bit float WAV file.
fn peak(path: &std::path::Path) -> f32 {
    let bytes = std::fs::read(path).unwrap();
    let data = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
    bytes[data..].as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b).abs()).fold(0.0, f32::max)
}

/// A bounce and Save Copy In take the settings of the live plugins along, and what those hold: a plugin that saves a
/// setting another way than it takes it (the gain's mode B) sounds there as it plays, also when nothing was saved yet.
#[test]
fn a_bounce_and_a_saved_copy_sound_as_the_live_plugin_does() {
    crate::track_preset_state::install_clap_fixture();
    let dir = tempfile::tempdir().unwrap();
    let mut e = Engine::default();
    e.execute("track.new", &json!({"name": "Tone", "format": "stereo"})).unwrap();
    e.execute("mix.insert", &json!({"track": "Tone", "slot": "a", "plugin": "signal_generator"})).unwrap();
    let bounce = |app: &mut SoundApp, name: &str| {
        let path = dir.path().join(name);
        app.run("file.bounce_mix", json!({"path": path, "bit_depth": "32f", "start": 0, "end": 24000})).unwrap();
        peak(&path)
    };
    let player = Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    let mut app = SoundApp::new(e, Some(player), Services::default());
    let tone = bounce(&mut app, "tone.wav");
    assert!(tone > 0.001, "{tone}");
    let params = json!({"7": 0.5, "3": 1.0});
    app.run("mix.insert", json!({"track": "Tone", "slot": "b", "plugin": "clap:org.soundcraft.test.gain", "params": params})).unwrap();
    next_frame(&app);
    app.player().unwrap().play(0, None, None);
    let track = app.engine.session().tracks[0].id;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let played = |app: &SoundApp| {
        app.player().unwrap().capture_states();
        app.player().unwrap().captured_values(track, 1).len() == 2
    };
    while !played(&app) && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    app.player().unwrap().stop();
    assert!(played(&app));
    let copy = dir.path().join("Copy.scraft").to_string_lossy().into_owned();
    app.run("session.save_copy", json!({"path": copy})).unwrap();
    let mut opened = Engine::default();
    opened.execute("session.open", &json!({"path": copy})).unwrap();
    let held = soundcraft_mix::settled_values(opened.session(), track, 1).len();
    let gain = bounce(&mut app, "gain.wav") / tone;
    assert!((gain - 0.5).abs() < 1e-3 && held == 2, "the bounce plays the gain at {gain}, not 0.5; the copy's state holds {held} of 2 values");
}

/// Waits until the live plugin of the first track's first insert has this gain, playing meanwhile.
fn plays_at(app: &SoundApp, gain: f64) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    app.player().unwrap().play(0, None, None);
    while live(app) != gain_state(gain) && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(live(app), gain_state(gain));
}

/// The gain plugin set to 0.5 in its own window, so the session has that only in its state, on a track of a new
/// session in `dir`. A lane drives the gain at 1.25, and it plays.
fn driven_gain(dir: &std::path::Path) -> (SoundApp, String) {
    let (mut app, [first, _]) = two_sessions_with(dir, |e, gain| {
        e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap();
        e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
        e.execute("mix.insert_state", &json!({"track": "Vox", "slot": "a", "state": b64::encode(&gain_state(gain))})).unwrap();
    });
    app.run("session.open", json!({"path": first})).unwrap();
    assert!(app.engine.session().tracks[0].mixer.inserts[0].as_ref().unwrap().params.is_empty());
    lane(&mut app, Some(1.25));
    plays_at(&app, 1.25);
    (app, first)
}

/// Draws the lane of the gain at `value`, or takes it away.
fn lane(app: &mut SoundApp, value: Option<f32>) {
    let track = &mut app.engine.session_mut().tracks[0];
    let param = AutoParam::Plugin { slot: 0, param: "7".into() };
    track.automation.retain(|l| l.param != param);
    if let Some(value) = value {
        track.mixer.automation_mode = soundcraft_model::AutomationMode::Read;
        track.lane_mut(&param).set_point(0, value);
    }
    next_frame(app);
}

fn own(app: &SoundApp) -> Option<f32> {
    app.engine.session().tracks[0].mixer.inserts[0].as_ref()?.own_params.get("7").copied()
}

/// #2917: the state saved while a lane drives a knob has the lane's value. The knob's own goes along, also through a
/// save before anything played, and it is what the knob returns to without the lane.
#[test]
fn a_knob_is_where_the_user_had_it_when_the_lane_it_was_saved_under_goes() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, path) = driven_gain(&dir.path().join("s"));
    app.run("session.save", json!({})).unwrap();
    assert_eq!((stored(&app), own(&app)), (Some(gain_state(1.25)), Some(0.5)));
    app.player().unwrap().stop();
    for _ in 0..2 {
        app.run("session.open", json!({"path": path})).unwrap();
        next_frame(&app);
        assert_eq!(own(&app), Some(0.5));
        app.run("session.save", json!({})).unwrap();
        assert_eq!(own(&app), Some(0.5), "a save before anything played keeps it");
    }
    plays_at(&app, 1.25);
    lane(&mut app, None);
    plays_at(&app, 0.5);
    app.capture_plugin_states();
    assert_eq!((stored(&app), own(&app)), (Some(gain_state(0.5)), None), "nothing drives it any more");
}

/// A lane taken away before the session is opened again, by hand or by an older save.
#[test]
fn a_knob_saved_under_a_lane_that_is_gone_when_it_is_opened_is_where_the_user_had_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = driven_gain(&dir.path().join("s"));
    app.capture_plugin_states();
    app.player().unwrap().stop();
    let mut s = app.engine.session().clone();
    s.tracks[0].automation.clear();
    let copy = dir.path().join("No lane.scraft").to_string_lossy().into_owned();
    Engine::new(s).execute("session.save_as", &json!({"path": copy})).unwrap();
    app.run("session.open", json!({"path": copy, "replace": true})).unwrap();
    next_frame(&app);
    plays_at(&app, 0.5);
}

/// A copy of the track, a saved copy and a bounce without the lane all agree.
#[test]
fn a_copy_made_under_a_lane_has_the_knobs_own_value_too() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = driven_gain(&dir.path().join("s"));
    let copy = dir.path().join("Copy.scraft").to_string_lossy().into_owned();
    app.run("session.save_copy", json!({"path": copy})).unwrap();
    app.run("track.duplicate", json!({"tracks": ["Vox"]})).unwrap();
    let kept = |s: &soundcraft_model::Session| -> Vec<Option<f32>> {
        s.tracks.iter().filter_map(|t| t.mixer.inserts[0].as_ref()).map(|i| i.own_params.get("7").copied()).collect()
    };
    assert_eq!(kept(app.engine.session()), [Some(0.5), Some(0.5)]);
    let mut opened = Engine::default();
    opened.execute("session.open", &json!({"path": copy})).unwrap();
    assert_eq!(kept(opened.session()), [Some(0.5)]);
}

/// Another width makes the plugin again from its settings of now, which have the lane's value.
#[test]
fn a_knob_under_a_lane_keeps_its_own_value_through_a_width_change() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = driven_gain(&dir.path().join("s"));
    app.engine.session_mut().tracks[0].format = soundcraft_model::ChannelFormat::Mono;
    next_frame(&app);
    plays_at(&app, 1.25);
    app.capture_plugin_states();
    assert_eq!(own(&app), Some(0.5));
    lane(&mut app, None);
    plays_at(&app, 0.5);
}

/// A preset's state, or a stored value, takes the place of the plugin's own.
#[test]
fn another_state_or_a_stored_value_replaces_the_knobs_own_value() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = driven_gain(&dir.path().join("s"));
    app.capture_plugin_states();
    assert_eq!(own(&app), Some(0.5));
    app.run("mix.insert_state", json!({"track": "Vox", "slot": "a", "state": b64::encode(&gain_state(0.75))})).unwrap();
    assert_eq!(own(&app), None);
    next_frame(&app);
    plays_at(&app, 1.25);
    lane(&mut app, None);
    plays_at(&app, 0.75);
}
