//! An output device that does not answer does not hold the app up: it runs on the silent clock,
//! says so, and takes the device up when it answers (#2222).
use serde_json::json;
use soundcraft_playback::Player;
use soundcraft_ui_egui::{Services, SoundApp};
use std::sync::mpsc::{Sender, channel};

/// An app whose output device answers when the returned sender does.
fn app_waiting_for_its_output() -> (SoundApp, Sender<bool>) {
    let engine = soundcraft_engine::Engine::default();
    let (answer, answered) = channel();
    let player = Player::waiting_for_output(engine.session_arc(), answered);
    (SoundApp::new(engine, Some(player), Services::default()), answer)
}

/// One frame of the app's logic, with nothing drawn.
fn frame(ctx: &egui::Context, app: &mut SoundApp) {
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.logic(ui.ctx()));
    out.textures_delta.clear();
}

/// Run the app's per-frame logic until `done`, for up to five seconds.
fn frames_until(app: &mut SoundApp, done: impl Fn(&SoundApp) -> bool) -> bool {
    let ctx = egui::Context::default();
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(5) {
        frame(&ctx, app);
        if done(app) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    false
}

#[test]
fn the_app_says_the_device_has_not_answered_and_takes_it_up_when_it_does() {
    let (mut app, answer) = app_waiting_for_its_output();
    assert!(frames_until(&mut app, |app| app.ui.status.contains("has not answered yet")), "status: {}", app.ui.status);
    let r = app.run("ui.audio_device", json!({})).unwrap();
    assert_eq!((&r["device"]["silent"], &r["device"]["pending"]), (&json!(true), &json!(true)), "{r}");
    // The audio system is not asked to list its devices while it has not answered.
    let r = app.run("ui.audio_device", json!({"list": true})).unwrap();
    assert!(r["systems"].is_null(), "{r}");
    // The setup commands tell the silent clock of an outstanding answer from a final one.
    for command in ["setup.playback_engine", "setup.hardware"] {
        let r = app.run(command, json!({})).unwrap();
        assert_eq!((&r["applied"], &r["pending"]), (&json!(false), &json!(true)), "{command}: {r}");
    }

    answer.send(true).unwrap();
    assert!(frames_until(&mut app, |app| app.player().is_some_and(|p| !p.silent)), "the device that answered is not in use");
    assert!(app.ui.status.contains("“Late device” has answered and is in use"), "status: {}", app.ui.status);
    let r = app.run("ui.audio_device", json!({})).unwrap();
    let device = &r["device"];
    assert_eq!((&device["name"], &device["id"]), (&json!("Late device"), &json!("late")), "{r}");
    assert_eq!((&device["silent"], &device["pending"]), (&json!(false), &json!(false)), "{r}");
    let r = app.run("setup.playback_engine", json!({})).unwrap();
    assert_eq!((&r["applied"], &r["pending"]), (&json!(true), &json!(false)), "{r}");
}

#[test]
fn the_waiting_notice_follows_what_the_status_line_held_before_the_first_frame() {
    let (mut app, _answer) = app_waiting_for_its_output();
    app.ui.status = "The previous Orion-Studio Nightly session did not finish normally.".into();
    assert!(frames_until(&mut app, |app| app.ui.status.contains("has not answered yet")), "status: {}", app.ui.status);
    assert!(
        app.ui.status.starts_with("The previous Orion-Studio Nightly session did not finish normally. Audio output:"),
        "status: {}",
        app.ui.status
    );
}

/// A player that starts waiting after the first frame, as after Reconnect or Apply, says so in place
/// of what the status line holds by then, so the line does not grow with each one.
#[test]
fn the_waiting_notice_of_a_later_player_replaces_the_status_line() {
    let engine = soundcraft_engine::Engine::default();
    let mut app = SoundApp::new(engine, None, Services::default());
    let ctx = egui::Context::default();
    frame(&ctx, &mut app);
    app.ui.status = "Said some time ago.".into();
    let (_answer, answered) = channel();
    app.set_player(Some(Player::waiting_for_output(app.engine.session_arc(), answered)));
    frame(&ctx, &mut app);
    assert!(app.ui.status.starts_with("Audio output: the device has not answered yet"), "status: {}", app.ui.status);
}

#[test]
fn a_device_that_answers_that_it_cannot_open_leaves_the_silent_clock_and_says_so() {
    let (mut app, answer) = app_waiting_for_its_output();
    assert!(frames_until(&mut app, |app| app.ui.status.contains("has not answered yet")));
    answer.send(false).unwrap();
    assert!(frames_until(&mut app, |app| app.ui.status.contains("cannot be opened")), "status: {}", app.ui.status);
    let player = app.player().unwrap();
    assert!(player.silent && !player.output_pending());
    let r = app.run("setup.playback_engine", json!({})).unwrap();
    assert_eq!((&r["applied"], &r["pending"]), (&json!(false), &json!(false)), "{r}");
}

#[test]
fn a_take_in_progress_is_finished_before_the_late_device_is_taken_up() {
    let (mut app, answer) = app_waiting_for_its_output();
    assert!(frames_until(&mut app, |app| app.ui.status.contains("has not answered yet")));
    app.engine.transport.recording = true;
    answer.send(true).unwrap();
    // The answer is there before the frames that must leave it alone are run.
    let answered = (0..1_000).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(5));
        app.player().is_some_and(|p| p.output_answered())
    });
    assert!(answered, "the device did not answer");
    assert!(!frames_until_quickly(&mut app), "the player was replaced under a take");
    assert!(app.player().is_some_and(|p| p.output_pending()), "the answer waits for the take to end");
    app.engine.transport.recording = false;
    assert!(frames_until(&mut app, |app| app.player().is_some_and(|p| !p.silent)));
}

/// A quarter of a second of frames: whether the device was taken up within them.
fn frames_until_quickly(app: &mut SoundApp) -> bool {
    let ctx = egui::Context::default();
    for _ in 0..50 {
        frame(&ctx, app);
        if app.player().is_some_and(|p| !p.silent) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    false
}

/// With a record-enabled audio track in the session, the input device is not opened while the
/// output has not answered: it goes through the same audio system, on the UI thread, and would
/// hold the window up (#2222). Record says why it cannot start.
#[test]
fn the_input_is_not_opened_while_the_output_has_not_answered() {
    let (mut app, _answer) = app_waiting_for_its_output();
    let t = app.run("track.new", json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    assert!(frames_until(&mut app, |app| app.ui.status.contains("has not answered yet")), "status: {}", app.ui.status);
    assert!(!frames_until_quickly(&mut app), "nothing answered");
    assert!(app.recorder.is_none(), "the input was opened");
    assert!(!app.ui.status.contains("No audio input"), "the input was tried: {}", app.ui.status);

    let _ = app.run("transport.record", json!({}));
    let refused = frames_until(&mut app, |app| app.ui.status.contains("Cannot record: the audio output device has not answered yet"));
    assert!(refused, "status: {}", app.ui.status);
    assert!(app.recorder.is_none(), "Record opened the input");
    assert!(!app.engine.transport.recording, "a pass started without its input");
}

/// Record asked for before the app has said that the output has not answered: the reason Record
/// gives stays on the status line, where the notice of the waiting would have taken its place in
/// the same frame.
#[test]
fn record_refused_before_the_waiting_notice_keeps_its_reason() {
    let (mut app, _answer) = app_waiting_for_its_output();
    let t = app.run("track.new", json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    let _ = app.run("transport.record", json!({}));
    let ctx = egui::Context::default();
    for _ in 0..3 {
        frame(&ctx, &mut app);
    }
    assert!(app.ui.status.contains("Cannot record: the audio output device has not answered yet"), "status: {}", app.ui.status);
    assert!(app.recorder.is_none() && !app.engine.transport.recording);
}

/// An app waiting for its output with a plugin on a track, whose state the session was given twice: the slot is past the
/// generation a player would start counting from.
fn app_waiting_with_a_plugin() -> (SoundApp, Sender<bool>, soundcraft_model::TrackId) {
    crate::track_preset_state::install_clap_fixture();
    let state: Vec<u8> = [0.5f64, 0.0].into_iter().flat_map(f64::to_le_bytes).collect();
    let state = soundcraft_model::b64::encode(&state);
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"count": 1, "name": "Vox", "format": "stereo"})).unwrap();
    engine.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    for _ in 0..2 {
        engine.execute("mix.insert_state", &json!({"track": "Vox", "slot": "a", "state": state})).unwrap();
    }
    let vox = engine.session().track_by_name("Vox").unwrap().id;
    let (answer, answered) = channel();
    let player = Player::waiting_for_output(engine.session_arc(), answered);
    let mut app = SoundApp::new(engine, Some(player), Services::default());
    assert!(frames_until(&mut app, |app| app.ui.status.contains("has not answered yet")));
    (app, answer, vox)
}

/// The player on the late device is made with the engine's plugin state generations, as every
/// other player is: its instance of a plugin is the one the session's state is for, so a state
/// read from it afterwards is stored and not dropped as an older one's.
#[test]
fn the_late_player_has_the_engines_plugin_state_generations() {
    let (mut app, answer, vox) = app_waiting_with_a_plugin();
    answer.send(true).unwrap();
    assert!(frames_until(&mut app, |app| app.player().is_some_and(|p| !p.silent)), "the device that answered is not in use");
    let generation = app.engine.state_generation(vox, 0);
    assert_ne!(generation, 0);
    assert_eq!(app.player().unwrap().state_generation(vox, 0), Some(generation));
}

/// A plugin that gives a state it then refuses doesn't take what the session held, as when the
/// device is changed by hand.
#[test]
fn a_late_device_keeps_the_stored_state_a_plugin_refuses_the_settings_for() {
    let (mut app, answer, vox) = app_waiting_with_a_plugin();
    let stored = |app: &SoundApp| app.engine.session().track(vox).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes();
    let before = stored(&app);
    assert!(before.is_some());
    app.player().unwrap().set_state_reader(vox, 0, Box::new(|| Some(vec![0xff; 16])));
    answer.send(true).unwrap();
    assert!(frames_until(&mut app, |app| app.player().is_some_and(|p| !p.silent)), "the device that answered is not in use");
    assert_eq!(stored(&app), before);
}

/// A note played in the MIDI Editor (`midi.audition`) is not heard while the silent clock runs, and
/// is told so; from the frame that takes the device up, it can be.
#[test]
fn notes_can_be_heard_from_the_frame_that_takes_the_device_up() {
    let (mut app, answer) = app_waiting_for_its_output();
    assert!(frames_until(&mut app, |app| app.ui.status.contains("has not answered yet")));
    assert!(!app.engine.live_audio, "nothing is heard on the silent clock");
    answer.send(true).unwrap();
    assert!(frames_until(&mut app, |app| app.player().is_some_and(|p| !p.silent)), "the device that answered is not in use");
    assert!(app.engine.live_audio, "a note asked for right after is refused as unheard");
}
