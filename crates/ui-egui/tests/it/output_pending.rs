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

    answer.send(true).unwrap();
    assert!(frames_until(&mut app, |app| app.player.as_ref().is_some_and(|p| !p.silent)), "the device that answered is not in use");
    assert!(app.ui.status.contains("“Late device” has answered and is in use"), "status: {}", app.ui.status);
    let r = app.run("ui.audio_device", json!({})).unwrap();
    assert_eq!((&r["device"]["name"], &r["device"]["silent"], &r["device"]["pending"]), (&json!("Late device"), &json!(false), &json!(false)), "{r}");
}

#[test]
fn a_device_that_answers_that_it_cannot_open_leaves_the_silent_clock_and_says_so() {
    let (mut app, answer) = app_waiting_for_its_output();
    assert!(frames_until(&mut app, |app| app.ui.status.contains("has not answered yet")));
    answer.send(false).unwrap();
    assert!(frames_until(&mut app, |app| app.ui.status.contains("cannot be opened")), "status: {}", app.ui.status);
    let player = app.player.as_ref().unwrap();
    assert!(player.silent && !player.output_pending());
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
        app.player.as_ref().is_some_and(|p| p.output_answered())
    });
    assert!(answered, "the device did not answer");
    assert!(!frames_until_quickly(&mut app), "the player was replaced under a take");
    assert!(app.player.as_ref().is_some_and(|p| p.output_pending()), "the answer waits for the take to end");
    app.engine.transport.recording = false;
    assert!(frames_until(&mut app, |app| app.player.as_ref().is_some_and(|p| !p.silent)));
}

/// A quarter of a second of frames: whether the device was taken up within them.
fn frames_until_quickly(app: &mut SoundApp) -> bool {
    let ctx = egui::Context::default();
    for _ in 0..50 {
        frame(&ctx, app);
        if app.player.as_ref().is_some_and(|p| !p.silent) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    false
}
