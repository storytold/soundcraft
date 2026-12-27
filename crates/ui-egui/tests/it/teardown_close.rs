//! #4136: closing the window with hosted plugins is held while their teardown spreads over
//! frames, then issues again by itself, instead of freezing in one unresponsive burst.

use egui::accesskit::Role;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Insert, TrackKind};
use soundcraft_playback::Player;
use soundcraft_ui_egui::{Services, SoundApp};

/// The host teardown queues and worker are process-wide, so these close-path tests run one at a time.
static TEARDOWN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// An app with the test CLAP plugin on insert A, playing even without an audio device.
fn app_with_a_hosted_plugin() -> SoundApp {
    crate::track_preset_state::install_clap_fixture();
    let mut engine = Engine::default();
    let track = engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Vox"));
    engine.session_mut().track_mut(track).unwrap().mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.gain"));
    let player = Player::new(engine.session_arc());
    assert_eq!(player.capture_states().len(), 1, "the fixture plugin must load even without an audio device");
    SoundApp::new(engine, Some(player), Services::default())
}

fn close_input() -> egui::RawInput {
    let mut raw = egui::RawInput::default();
    raw.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    raw
}

fn cancelled(output: &egui::LogicOutput) -> bool {
    output.viewport_commands.get(&egui::ViewportId::ROOT).is_some_and(|v| v.iter().any(|c| matches!(c, egui::ViewportCommand::CancelClose)))
}

fn closed(output: &egui::LogicOutput) -> bool {
    output.viewport_commands.get(&egui::ViewportId::ROOT).is_some_and(|v| v.iter().any(|c| matches!(c, egui::ViewportCommand::Close)))
}

/// One frame of the app's logic and its close path, as the desktop shell drives them.
fn frame(ctx: &egui::Context, app: &mut SoundApp, mut raw: egui::RawInput) -> egui::LogicOutput {
    app.raw_input_hook(ctx, &mut raw);
    ctx.run_logic(&raw, |ctx| {
        app.logic(ctx);
        app.close_path(ctx);
    })
}

#[test]
fn a_close_with_hosted_plugins_is_held_until_their_teardown_drains_then_issues_again() {
    let _one_at_a_time = TEARDOWN.lock().unwrap();
    let mut app = app_with_a_hosted_plugin();
    // The unsaved-changes decision is already made; what is tested here is the teardown wait.
    app.quit_requested = true;
    let ctx = egui::Context::default();
    let out = frame(&ctx, &mut app, close_input());
    assert!(cancelled(&out), "the close is held while the plugins come down: {:?}", out.viewport_commands);
    assert!(!closed(&out));
    assert!(app.player().is_none(), "the player is already retired: the wait is for its plugins, not its stream");
    assert!(app.run("track.new", json!({})).unwrap_err().contains("closing"), "commands are refused while closing");

    // Frames release the instances a few at a time; the held close then issues again by itself.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut again = false;
    while std::time::Instant::now() < deadline {
        if closed(&frame(&ctx, &mut app, egui::RawInput::default())) {
            again = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(again, "the held close did not issue again once the teardown queues drained");

    // The re-issued close meets empty queues and goes through.
    let out = frame(&ctx, &mut app, close_input());
    assert!(!cancelled(&out), "nothing holds it any more: {:?}", out.viewport_commands);
}

fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.close_path(&ctx);
            app.ui(ui);
        },
        app,
    )
}

/// The wait is not a silent freeze: its modal is named and modal in the accessibility tree.
#[test]
fn the_closing_wait_is_a_named_modal_in_the_accessibility_tree() {
    let _one_at_a_time = TEARDOWN.lock().unwrap();
    let mut app = app_with_a_hosted_plugin();
    app.quit_requested = true;
    let mut h = harness(app);
    h.run_steps(2);
    h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    h.run_steps(3);

    let dialog = h.get_by_role_and_label(Role::Dialog, "Closing plugins…");
    assert!(dialog.accesskit_node().is_modal());
    h.get_by_role_and_label(Role::Status, "Closing plugins…");

    // Do not leak this test's shared host queue into another test.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while soundcraft_playback::teardown_pending() > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    soundcraft_engine::release_dropped_plugins();
}

#[test]
fn a_close_without_hosted_plugins_is_not_held() {
    let _one_at_a_time = TEARDOWN.lock().unwrap();
    let engine = Engine::default();
    let player = Player::new(engine.session_arc());
    let mut app = SoundApp::new(engine, Some(player), Services::default());
    app.quit_requested = true;
    let ctx = egui::Context::default();
    let out = frame(&ctx, &mut app, close_input());
    assert!(!cancelled(&out), "with nothing to tear down the close goes through: {:?}", out.viewport_commands);
}
