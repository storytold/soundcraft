//! Bounce Mix renders across frames behind a progress window instead of freezing the app.
use egui::{accesskit::Role, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp};
use std::path::{Path, PathBuf};

fn harness() -> Harness<'static, SoundApp> {
    harness_with_app(SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default()))
}

fn harness_with_app(app: SoundApp) -> Harness<'static, SoundApp> {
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

/// How many frames a bounce may take before a test calls it stuck. A frame renders for a slice of
/// wall-clock time, so a slow CPU needs many more frames than the harness's `max_steps`.
const MAX_FRAMES: usize = 100_000;

/// Steps frames until the bounce ends, then lets the app settle.
fn finish_bounce(h: &mut Harness<'_, SoundApp>) {
    let mut frames = 0;
    while h.state().bounce.is_some() {
        h.step();
        frames += 1;
        assert!(frames < MAX_FRAMES, "the bounce did not finish within {MAX_FRAMES} frames");
    }
    h.run();
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("soundcraft-ui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn bounce_from_dialog(h: &mut Harness<'_, SoundApp>, file: &Path) {
    let app = h.state_mut();
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    if let Some(Dialog::Bounce { path, .. }) = &mut app.dialogs.open {
        *path = file.to_string_lossy().into_owned();
    }
    h.run_steps(2);
    h.get_by_label("Bounce").click();
    h.run_steps(3);
    assert!(h.state().bounce.is_some(), "{}", h.state().ui.status);
    assert!(h.query_by_label("Bounce Mix").is_none());
}

#[test]
fn enter_on_a_focused_cancel_closes_the_dialog_and_starts_no_bounce() {
    let dir = scratch("bounce-enter-cancel");
    let file = dir.join("Mix.wav");
    let mut h = harness();
    let app = h.state_mut();
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    if let Some(Dialog::Bounce { path, .. }) = &mut app.dialogs.open {
        *path = file.to_string_lossy().into_owned();
    }
    h.run_steps(2);
    h.get_by_label("Cancel").focus();
    h.run_steps(2);
    h.event(egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(3);
    assert!(h.state().dialogs.open.is_none());
    assert!(h.state().bounce.is_none(), "Cancel started a bounce");
    assert!(!file.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bounce_renders_across_frames_with_progress_until_its_file_is_written() {
    let dir = scratch("bounce-frames");
    let mut h = harness();
    bounce_from_dialog(&mut h, &dir.join("Mix.wav"));
    let frames = h.state().bounce.as_ref().map_or(0, |b| b.range().len());
    let mut progress = Vec::new();
    for _ in 0..4 {
        progress.push(h.state().bounce.as_ref().map_or(1.0, |b| b.progress()));
        h.get_by_label("Cancel");
        h.step();
    }
    assert!(progress.is_sorted() && progress[0] < progress[3] && progress[3] < 1.0, "{progress:?}");
    finish_bounce(&mut h);
    assert!(h.state().bounce.is_none());
    assert!(h.state().ui.status.starts_with("Bounced Mix.wav (peak"), "{}", h.state().ui.status);
    let (_, file) = craft_audio::decode(&std::fs::read(dir.join("Mix.wav")).unwrap(), None).unwrap();
    // The true peak too, which a 0 dBFS sample peak can hide: the number shown is the written
    // audio's true peak, not its sample peak.
    let mut meter = soundcraft_dsp::meter::LoudnessMeter::new(h.state().engine.session().sample_rate.as_f64() as f32, file.channels.len());
    meter.process(&file.channels, file.frames());
    let status = &h.state().ui.status;
    assert!(status.ends_with(&format!("true peak {:.1} dBTP)", meter.true_peak_db())), "{status}");
    assert_eq!(file.frames() as i64, frames);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// It ends by itself, maybe minutes later, wherever the focus is by then.
#[test]
fn the_end_of_a_bounce_is_heard() {
    let dir = scratch("bounce-heard");
    let mut h = harness();
    bounce_from_dialog(&mut h, &dir.join("Heard.wav"));
    finish_bounce(&mut h);
    let heard =
        h.query_all_by_label_contains("Bounced Heard.wav").filter(|n| n.accesskit_node().data().live() == Some(egui::accesskit::Live::Polite));
    assert_eq!(heard.count(), 1, "{}", h.state().ui.status);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn publication_has_its_own_frame_and_escape_does_not_cancel_it() {
    let dir = scratch("bounce-publish-frame");
    let mut h = harness();
    let path = dir.join("Mix.wav");
    bounce_from_dialog(&mut h, &path);
    let mut calls = 0;
    while !h.state().bounce.as_ref().is_some_and(|job| job.is_publishing()) {
        assert!(h.state().bounce.is_some(), "publication was not deferred to another frame");
        h.step();
        calls += 1;
        assert!(calls < MAX_FRAMES);
    }
    h.get_by_label("Writing the finished file");
    assert_eq!(h.state().ui.announcement, "Publishing Mix.wav");
    // Run the modal without polling the worker; Esc must not discard a partially published file.
    let ctx = h.ctx.clone();
    let raw = egui::RawInput {
        events: vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
        ..Default::default()
    };
    ctx.run_ui(raw, |ui| soundcraft_ui_egui::bounce::show(h.state_mut(), ui.ctx())).textures_delta.clear();
    assert!(h.state().bounce.is_some());
    finish_bounce(&mut h);
    assert!(h.state().ui.status.starts_with("Bounced Mix.wav"));
    assert!(path.exists());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(not(target_arch = "wasm32"))]
fn enter_publication(app: &mut SoundApp) {
    // A render slice is time based: on a loaded machine the first slice need not finish,
    // even for a short range. Stop at the first worker handle, before polling it.
    let ctx = egui::Context::default();
    for _ in 0..MAX_FRAMES {
        assert!(app.bounce.is_some(), "{}", app.ui.status);
        if app.bounce.as_ref().is_some_and(|job| job.is_publishing()) {
            return;
        }
        soundcraft_ui_egui::bounce::step(app, &ctx);
    }
    panic!("bounce did not reach publication");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn publishing_refuses_link_import_and_competing_export_until_the_worker_is_joined() {
    let dir = scratch("bounce-publish-reservation");
    let path = dir.join("Mix.wav");
    let (tx, rx) = std::sync::mpsc::channel();
    let mut h = harness_with_app(SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default()).with_control(rx));
    let app = h.state_mut();
    let source_count = app.engine.session().sources.len();
    let params = json!({"path": path, "start": 0, "end": 1024, "format": "wav"});
    soundcraft_ui_egui::bounce::start(app, &params);
    // Launch the real publication worker but do not poll/join it yet.
    enter_publication(app);
    let request = |app: &mut SoundApp, method: &str, params: serde_json::Value| {
        let (req, reply) = soundcraft_ui_egui::ControlRequest::new(method, params);
        tx.send(req).unwrap();
        soundcraft_ui_egui::control::drain(app, &egui::Context::default());
        reply.try_recv().unwrap()
    };
    for (command, params) in [
        ("file.import_audio", json!({"path": path, "link": true})),
        ("file.bounce_mix", json!({"path": path, "replace": true, "start": 0, "end": 1024})),
    ] {
        let result = request(app, "engine.execute", json!({"command": command, "params": params}));
        assert_eq!(result["ok"], false, "{result}");
        assert!(result["error"].as_str().unwrap().contains("finish publishing"));
    }
    let screenshot = request(app, "ui.screenshot", json!({"path": path}));
    assert_eq!(screenshot["ok"], false, "{screenshot}");
    assert!(screenshot["error"].as_str().unwrap().contains("finish publishing"));
    let quit = request(app, "app.quit", json!({}));
    assert_eq!(quit["ok"], false, "{quit}");
    assert!(quit["error"].as_str().unwrap().contains("finish publishing"));
    assert!(!app.quit_requested);
    assert_eq!(request(app, "session.inspect", json!({}))["ok"], true);
    // Stopping playback competes with nothing; starting it waits with the rest.
    app.engine.transport.playing = true;
    for command in ["transport.stop", "transport.pause", "transport.toggle"] {
        assert!(app.run(command, json!({})).is_ok(), "{command}");
    }
    // A Toggle behind a Stop that is waiting must not start playback again: it is a Stop too.
    assert!(!app.engine.transport_requests.iter().any(|r| matches!(r, soundcraft_engine::TransportRequest::TogglePlay)));
    app.engine.transport.playing = false;
    assert!(app.run("transport.toggle", json!({})).is_err());
    assert!(app.run("transport.play", json!({})).is_err());
    app.engine.transport_requests.clear();
    assert_eq!(app.engine.session().sources.len(), source_count);
    soundcraft_ui_egui::import::start(app, json!({"path": path, "link": true}));
    assert!(!app.imports.busy());
    finish_bounce(&mut h);
    let bytes = std::fs::read(&path).unwrap();
    assert!(h.state_mut().run("file.import_audio", json!({"path": path, "link": true})).is_ok());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn replacement_rechecks_live_session_when_rendering_finishes() {
    let dir = scratch("bounce-live-media");
    let path = dir.join("Mix.wav");
    let mut h = harness();
    let app = h.state_mut();
    // Make a valid existing WAV without adding it to the session.
    app.run("file.bounce_mix", json!({"path": path, "start": 0, "end": 1024})).unwrap();
    let original = std::fs::read(&path).unwrap();
    soundcraft_ui_egui::bounce::start(app, &json!({"path": path, "replace": true, "start": 0, "end": 2048}));
    assert!(app.bounce.is_some());
    // While rendering is still cancellable, the live session adopts the old file.
    app.run("file.import_audio", json!({"path": path, "link": true})).unwrap();
    let ctx = egui::Context::default();
    for _ in 0..MAX_FRAMES {
        if app.bounce.is_none() {
            break;
        }
        assert!(!app.bounce.as_ref().unwrap().is_publishing(), "linked media must not be published");
        soundcraft_ui_egui::bounce::step(app, &ctx);
    }
    assert!(app.bounce.is_none());
    assert!(app.ui.status.contains("session media"), "{}", app.ui.status);
    assert_eq!(std::fs::read(&path).unwrap(), original);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn bounce_does_not_publish_when_recording_is_queued_in_the_same_frame() {
    let dir = scratch("bounce-record-race");
    let path = dir.join("Mix.wav");
    let mut h = harness();
    let app = h.state_mut();
    soundcraft_ui_egui::bounce::start(app, &json!({"path": path, "start": 0, "end": 1024}));
    assert!(app.bounce.is_some());
    assert!(app.run("transport.record", json!({})).unwrap_err().contains("before recording"));
    assert!(app.bounce.is_some());
    // Model a request already enqueued before the bounce's command gate could refuse it.
    app.engine.transport_requests.push(soundcraft_engine::TransportRequest::Record(Default::default()));
    soundcraft_ui_egui::bounce::step(app, &egui::Context::default());
    assert!(app.bounce.is_none());
    assert!(!path.exists());
    assert!(app.ui.status.contains("before recording"));
    // Return to Zero turns a queued Record into RecordInto; that take cancels the bounce as well.
    soundcraft_ui_egui::bounce::start(app, &json!({"path": path, "start": 0, "end": 1024}));
    assert!(app.bounce.is_some());
    app.ui.status.clear();
    app.engine.transport_requests.clear();
    app.engine.transport_requests.push(soundcraft_engine::TransportRequest::RecordInto(soundcraft_time::Range::new(0, 48_000), Default::default()));
    app.engine.transport_requests.push(soundcraft_engine::TransportRequest::ReturnToZero);
    soundcraft_ui_egui::bounce::step(app, &egui::Context::default());
    assert!(app.bounce.is_none());
    assert!(!path.exists());
    assert!(app.ui.status.contains("before recording"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn quit_during_publication_reissues_close_without_approving_unsaved_changes() {
    let dir = scratch("bounce-publish-quit");
    let path = dir.join("Mix.wav");
    let mut h = harness();
    let app = h.state_mut();
    app.run("track.new", json!({})).unwrap();
    assert!(app.engine.is_dirty());
    soundcraft_ui_egui::bounce::start(app, &json!({"path": path, "start": 0, "end": 1024}));
    enter_publication(app);
    assert!(app.run("app.quit", json!({})).unwrap_err().contains("finish publishing"));
    assert!(!app.quit_requested);
    let ctx = h.ctx.clone();
    // A native close, unlike a scripted quit, is deferred to the ordinary save decision.
    let mut raw = egui::RawInput::default();
    raw.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    let output = ctx.run_logic(&raw, |ctx| h.state_mut().close_path(ctx));
    assert!(
        output.viewport_commands.get(&egui::ViewportId::ROOT).is_some_and(|v| v.iter().any(|cmd| matches!(cmd, egui::ViewportCommand::CancelClose)))
    );
    let mut closed = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        let output = ctx.run_logic(&egui::RawInput::default(), |ctx| soundcraft_ui_egui::bounce::step(h.state_mut(), ctx));
        closed |=
            output.viewport_commands.get(&egui::ViewportId::ROOT).is_some_and(|v| v.iter().any(|cmd| matches!(cmd, egui::ViewportCommand::Close)));
        if h.state().bounce.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(closed, "publication did not reissue the deferred close");
    assert!(!h.state().quit_requested, "must go through normal unsaved-changes decision");
    assert!(h.state().engine.is_dirty());
    assert!(path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_quit_during_publication_reissues_close_and_preserves_save_decision() {
    for (name, route) in [("native", 0), ("egui", 1), ("shortcut", 2)] {
        let dir = scratch(name);
        let path = dir.join("Mix.wav");
        let mut h = harness();
        let app = h.state_mut();
        app.run("track.new", json!({})).unwrap();
        assert!(app.engine.is_dirty());
        soundcraft_ui_egui::bounce::start(app, &json!({"path": path, "start": 0, "end": 1024}));
        enter_publication(app);
        match route {
            0 => soundcraft_ui_egui::menus::invoke_menu(app, "app.quit", ""),
            1 => drop(soundcraft_ui_egui::dialogs::run_or_ask(app, "app.quit", json!({}))),
            _ => assert!(soundcraft_ui_egui::menus::invoke_shortcut_dialog(app, "app.quit")),
        }
        assert!(app.dialogs.open.is_none(), "{name} must wait before asking");
        assert!(!app.quit_requested);
        let ctx = h.ctx.clone();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut closed = false;
        while std::time::Instant::now() < deadline {
            let output = ctx.run_logic(&egui::RawInput::default(), |ctx| soundcraft_ui_egui::bounce::step(h.state_mut(), ctx));
            closed |= output
                .viewport_commands
                .get(&egui::ViewportId::ROOT)
                .is_some_and(|v| v.iter().any(|cmd| matches!(cmd, egui::ViewportCommand::Close)));
            if h.state().bounce.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(closed, "{name} did not reissue close");
        assert!(!h.state().quit_requested && h.state().engine.is_dirty());
        assert!(path.exists());
        let mut raw = egui::RawInput::default();
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        let _ = ctx.run_logic(&raw, |ctx| h.state_mut().close_path(ctx));
        assert!(matches!(h.state().dialogs.open, Some(Dialog::SaveChanges { .. })));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn accepted_control_quit_during_rendering_does_not_start_publication() {
    let dir = scratch("bounce-rendering-quit");
    let path = dir.join("Mix.wav");
    let (tx, rx) = std::sync::mpsc::channel();
    let mut h = harness_with_app(SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default()).with_control(rx));
    let app = h.state_mut();
    app.run("track.new", json!({})).unwrap();
    // Existing mix must remain untouched when the accepted quit stops rendering.
    app.run("file.bounce_mix", json!({"path": path, "start": 0, "end": 1024})).unwrap();
    let before = std::fs::read(&path).unwrap();
    soundcraft_ui_egui::bounce::start(app, &json!({"path": path, "replace": true, "start": 0, "end": 2048}));
    assert!(app.bounce.as_ref().is_some_and(|job| !job.is_publishing()));
    let (req, reply) = soundcraft_ui_egui::ControlRequest::new("app.quit", json!({}));
    tx.send(req).unwrap();
    soundcraft_ui_egui::control::drain(app, &egui::Context::default());
    assert_eq!(reply.try_recv().unwrap()["ok"], true);
    assert!(app.quit_requested);
    soundcraft_ui_egui::bounce::step(app, &egui::Context::default());
    assert!(app.bounce.is_none(), "accepted quit must not start publishing");
    assert!(app.quit_requested);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bounce_keeps_going_while_the_window_is_hidden() {
    let dir = scratch("bounce-hidden");
    let mut h = harness();
    bounce_from_dialog(&mut h, &dir.join("Hidden.wav"));
    let ctx = h.ctx.clone();
    let mut calls = 0;
    while h.state().bounce.is_some() {
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| h.state_mut().logic(ctx));
        assert!(h.state().bounce.is_none() || ctx.has_requested_repaint());
        calls += 1;
        assert!(calls < MAX_FRAMES);
    }
    assert!(calls > 3, "{calls}");
    assert!(h.state().ui.status.starts_with("Bounced Hidden.wav"), "{}", h.state().ui.status);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_session_cannot_be_replaced_while_it_bounces() {
    let dir = scratch("bounce-replace");
    let mut h = harness();
    let tracks = h.state().engine.session().tracks.len();
    bounce_from_dialog(&mut h, &dir.join("Mix.wav"));
    for id in ["session.new", "session.open", "session.close", "session.revert"] {
        let err = h.state_mut().run(id, json!({"path": dir.join("Other.scraft").to_string_lossy()})).unwrap_err();
        assert!(err.contains("bounce"), "{id}: {err}");
    }
    assert_eq!(h.state().engine.session().tracks.len(), tracks);
    assert!(h.state().bounce.is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(h.state_mut().run("session.close", json!({})).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_existing_mix_is_only_replaced_after_confirmation() {
    let dir = scratch("bounce-confirm-overwrite");
    let file = dir.join("Mix.wav");
    std::fs::write(&file, b"old mix").unwrap();
    let mut h = harness();
    let app = h.state_mut();
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    if let Some(Dialog::Bounce { path, .. }) = &mut app.dialogs.open {
        *path = file.to_string_lossy().into_owned();
    }
    h.run_steps(2);
    assert!(h.query_by_label("Bounce").is_none());
    assert_eq!(std::fs::read(&file).unwrap(), b"old mix");
    h.get_by_label("Replace").click();
    h.run_steps(3);
    finish_bounce(&mut h);
    let data = std::fs::read(&file).unwrap();
    assert!(craft_audio::decode(&data, Some("wav")).is_ok());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_bounce_replace_warning_is_announced_once_per_destination_change() {
    use egui::accesskit::{Live, Role};
    let dir = scratch("bounce-accessible-replace");
    let file = dir.join("Mix.wav");
    let other = dir.join("Other.wav");
    let fresh = dir.join("Fresh.wav");
    std::fs::write(&file, b"old mix").unwrap();
    std::fs::write(&other, b"other mix").unwrap();

    let mut h = harness();
    let set_destination = |app: &mut SoundApp, destination: &Path| {
        if let Some(Dialog::Bounce { path, .. }) = &mut app.dialogs.open {
            *path = destination.to_string_lossy().into_owned();
        } else {
            panic!("Bounce dialog not open");
        }
    };
    let announcements = |h: &Harness<'_, SoundApp>| {
        craft_ui::runtime::frame::take_output(&h.ctx)
            .announcements
            .into_iter()
            .filter(|s| s.contains("already exists") || s.contains("Bounce is available"))
            .collect::<Vec<_>>()
    };
    let app = h.state_mut();
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    set_destination(app, &fresh);
    h.run_steps(2);
    assert!(announcements(&h).is_empty());
    h.get_by_role_and_label(Role::TextInput, "File").focus();
    h.run_steps(2);

    set_destination(h.state_mut(), &file);
    h.step();
    let warning = "“Mix.wav” already exists. Do you want to replace it?";
    assert_eq!(announcements(&h), [warning]);
    let status = h.get_by_role_and_label(Role::Status, warning);
    assert_eq!(status.accesskit_node().data().live(), Some(Live::Polite));
    assert!(h.get_by_role_and_label(Role::TextInput, "File").is_focused());
    h.get_by_role_and_label(Role::Button, "Replace");
    h.run_steps(3);
    assert!(announcements(&h).is_empty(), "idle frames must not repeat the warning");

    set_destination(h.state_mut(), &other);
    h.step();
    assert_eq!(announcements(&h), ["“Other.wav” already exists. Do you want to replace it?"]);
    h.run_steps(2);
    assert!(announcements(&h).is_empty());
    set_destination(h.state_mut(), &fresh);
    h.step();
    assert_eq!(announcements(&h), ["Bounce is available."]);
    h.get_by_role_and_label(Role::Button, "Bounce");
    h.run_steps(2);
    assert!(announcements(&h).is_empty());

    set_destination(h.state_mut(), &file);
    h.step();
    assert_eq!(announcements(&h), [warning]);
    h.get_by_label("Cancel").click();
    h.run_steps(2);
    assert!(h.state().bounce.is_none());
    assert_eq!(std::fs::read(&file).unwrap(), b"old mix");
    assert_eq!(std::fs::read(&other).unwrap(), b"other mix");
    assert!(!fresh.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancel_or_escape_stops_a_bounce_and_leaves_no_file() {
    let dir = scratch("bounce-cancel");
    let mut h = harness();
    bounce_from_dialog(&mut h, &dir.join("Clicked.wav"));
    h.get_by_label("Cancel").click();
    h.run_steps(2);
    assert!(h.state().bounce.is_none());
    assert_eq!(h.state().ui.status, "Bounce cancelled");
    bounce_from_dialog(&mut h, &dir.join("Escaped.wav"));
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(h.state().bounce.is_none());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The largest gap between `int` and `float` in 16-bit LSBs.
fn max_error_lsb(int: &Path, float: &Path) -> f64 {
    let (_, a) = craft_audio::decode(&std::fs::read(int).unwrap(), None).unwrap();
    let (_, b) = craft_audio::decode(&std::fs::read(float).unwrap(), None).unwrap();
    let mut worst = 0.0f64;
    for (i, f) in a.channels.iter().zip(&b.channels) {
        for (x, y) in i.iter().zip(f) {
            worst = worst.max((f64::from(*x) - f64::from(y.clamp(-1.0, 1.0))).abs() * 32768.0);
        }
    }
    worst
}

/// Bounces from the dialog at `bit_depth`, ticking Dither when `dither`, and waits for the file.
fn bounce_with(h: &mut Harness<'_, SoundApp>, file: &Path, bit_depth: &str, dither: bool) {
    let app = h.state_mut();
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    if let Some(Dialog::Bounce { path, bit_depth: depth, .. }) = &mut app.dialogs.open {
        *path = file.to_string_lossy().into_owned();
        *depth = bit_depth.into();
    }
    h.run_steps(2);
    if dither {
        h.get_by_label("Dither (TPDF)").click();
        h.run_steps(2);
    }
    h.get_by_label("Bounce").click();
    h.run_steps(3);
    finish_bounce(h);
    assert!(h.state().bounce.is_none());
    assert!(file.exists(), "{}", h.state().ui.status);
}

#[test]
fn the_bounce_dialog_dithers_only_when_dither_is_ticked() {
    let dir = scratch("bounce-dither");
    let mut h = harness();
    let app = h.state_mut();
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    match &app.dialogs.open {
        Some(Dialog::Bounce { dither, .. }) => assert!(!dither, "Dither starts off"),
        other => panic!("{other:?}"),
    }
    app.dialogs.open = None;
    bounce_with(&mut h, &dir.join("Float.wav"), "32f", false);
    bounce_with(&mut h, &dir.join("Plain.wav"), "16", false);
    bounce_with(&mut h, &dir.join("Dithered.wav"), "16", true);
    let plain = max_error_lsb(&dir.join("Plain.wav"), &dir.join("Float.wav"));
    let dithered = max_error_lsb(&dir.join("Dithered.wav"), &dir.join("Float.wav"));
    assert!(plain <= 0.5 + 1e-3, "{plain}");
    assert!(dithered > 0.6, "{dithered}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Opens Bounce Mix at `bit_depth`, presses Normalize, drags onto Dither and lets go. Returns (normalize, dither,
/// whether the accessibility tree said Dither was disabled).
fn drag_normalize_onto_dither(bit_depth: &str) -> (bool, bool, bool) {
    let mut h = harness();
    let app = h.state_mut();
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    if let Some(Dialog::Bounce { bit_depth: depth, .. }) = &mut app.dialogs.open {
        *depth = bit_depth.into();
    }
    h.run_steps(2);
    let from = h.get_by_label("Normalize to -0.1 dBFS").rect().center();
    let dither_node = h.get_by_label("Dither (TPDF)");
    let to = dither_node.rect().center();
    let disabled = dither_node.accesskit_node().is_disabled();
    let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    h.event(egui::Event::PointerMoved(from));
    h.run_steps(1);
    h.event(button(from, true));
    h.run_steps(2);
    h.event(egui::Event::PointerMoved(to));
    h.run_steps(2);
    h.event(button(to, false));
    h.run_steps(2);
    match &h.state().dialogs.open {
        Some(Dialog::Bounce { normalize, dither, .. }) => (*normalize, *dither, disabled),
        other => panic!("{other:?}"),
    }
}

/// #399 in Bounce Mix: a drag from Normalize onto Dither ticks both, as a drag across any column of check boxes does.
/// At 32-bit float Dither is disabled, says so to assistive technology, and the drag leaves it off.
#[test]
fn dragging_from_normalize_onto_dither_ticks_both_unless_dither_is_disabled() {
    assert_eq!(drag_normalize_onto_dither("24"), (true, true, false), "Dither is enabled and takes Normalize's new state");
    let (_, dither, disabled) = drag_normalize_onto_dither("32f");
    assert!(disabled, "the tree says Dither is disabled at 32-bit float");
    assert!(!dither, "a disabled Dither keeps its value");
}

/// #3150: the status line names a plugin that dropped out of the bounce, and so it does for the
/// commands that render at once.
#[test]
fn the_status_line_names_a_plugin_that_dropped_out_of_a_bounce() {
    let dir = scratch("bounce-failed-plugin");
    let mut h = harness();
    let mut samples = vec![0.01_f32; 9_600];
    samples[4_800..4_810].fill(3e38);
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![samples.clone(), samples] };
    let app = h.state_mut();
    app.engine = soundcraft_engine::Engine::default();
    let s = app.engine.session_mut();
    let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Vox"));
    let source = soundcraft_engine::io::add_source(s, "hot", audio, None, soundcraft_model::FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "hot", source, 0, 0, 9_600);
    soundcraft_engine::edit::place_clip(s, track, clip);
    app.run("mix.insert", json!({"track": track.0, "slot": 0, "plugin": "gain", "params": {"gain": 24.0}})).unwrap();
    let says = "Gain on Vox put out invalid audio, so the rest was rendered without it.";

    soundcraft_ui_egui::bounce::start(h.state_mut(), &json!({"path": dir.join("Mix.wav")}));
    finish_bounce(&mut h);
    let status = &h.state().ui.status;
    assert!(status.starts_with(&format!("{says} Bounced Mix.wav (")), "{status}");
    assert_eq!(&h.state().ui.announcement, status, "screen readers hear it");
    for (command, params) in [("file.bounce_stems", json!({"dir": dir.join("stems")})), ("track.commit", json!({"tracks": [track.0]}))] {
        h.state_mut().ui.say(String::new());
        h.state_mut().run(command, params).unwrap();
        assert_eq!((h.state().ui.status.as_str(), h.state().ui.announcement.as_str()), (says, says), "{command}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The status line names a plugin the bounce went out without, and so it does for Commit.
#[test]
fn the_status_line_names_a_plugin_that_could_not_be_loaded() {
    soundcraft_clap_host::set_system_folders(false);
    soundcraft_vst3_host::set_system_folders(false);
    let dir = scratch("bounce-missing-plugin");
    let mut h = harness();
    let s = h.state_mut().engine.session_mut();
    let track = s.tracks.iter_mut().find(|t| t.kind == soundcraft_model::TrackKind::Audio && !t.clips().is_empty()).expect("a demo track");
    track.mixer.inserts[0] = Some(soundcraft_model::Insert::new("clap:test.gone"));
    let (id, name) = (track.id, track.name.clone());
    let says = format!("clap:test.gone on {name} could not be loaded, so the result is without it.");
    soundcraft_ui_egui::bounce::start(h.state_mut(), &json!({"path": dir.join("Mix.wav"), "end": 4_800}));
    finish_bounce(&mut h);
    let status = &h.state().ui.status;
    assert!(status.starts_with(&format!("{says} Bounced Mix.wav (")), "{status}");
    assert_eq!(&h.state().ui.announcement, status, "screen readers hear it");
    h.state_mut().run("track.commit", json!({"tracks": [id.0]})).unwrap();
    assert_eq!(h.state().ui.status, says);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The status line says when a clip's file is missing from a bounce, before the "Bounced" that looks fine.
#[test]
fn the_status_line_names_audio_that_is_missing_from_a_bounce() {
    let dir = scratch("bounce-missing-audio");
    let mut h = harness();
    let app = h.state_mut();
    app.engine = soundcraft_engine::Engine::default();
    let s = app.engine.session_mut();
    let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some("Vox"));
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 9_600]] };
    let source = soundcraft_engine::io::add_source(s, "Take", audio, None, soundcraft_model::FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "Take", source, 0, 0, 9_600);
    soundcraft_engine::edit::place_clip(s, track, clip);
    s.pool.remove(source);
    let says = "The audio file of Take on Vox is missing, so this was rendered without it.";

    soundcraft_ui_egui::bounce::start(h.state_mut(), &json!({"path": dir.join("Mix.wav")}));
    finish_bounce(&mut h);
    let status = &h.state().ui.status;
    assert!(status.starts_with(&format!("{says} Bounced Mix.wav (")), "{status}");
    assert_eq!(&h.state().ui.announcement, status, "screen readers hear it");
    h.state_mut().ui.say(String::new());
    h.state_mut().run("file.bounce_stems", json!({"dir": dir.join("stems")})).unwrap();
    assert_eq!(h.state().ui.status, says);

    // A plugin that could not be loaded comes after it: neither hides the other.
    soundcraft_clap_host::set_system_folders(false);
    h.state_mut().engine.session_mut().tracks[0].mixer.inserts[0] = Some(soundcraft_model::Insert::new("clap:test.gone"));
    let both = format!("{says} clap:test.gone on Vox could not be loaded, so the result is without it.");
    soundcraft_ui_egui::bounce::start(h.state_mut(), &json!({"path": dir.join("Mix.wav"), "replace": true}));
    finish_bounce(&mut h);
    assert!(h.state().ui.status.starts_with(&format!("{both} Bounced Mix.wav (")), "{}", h.state().ui.status);
    h.state_mut().run("file.bounce_stems", json!({"dir": dir.join("stems")})).unwrap();
    assert_eq!(h.state().ui.status, both);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn record_shortcuts_do_not_discard_a_rendering_bounce() {
    for (name, modifiers, key) in [("command-space", egui::Modifiers::COMMAND, egui::Key::Space), ("f12", egui::Modifiers::NONE, egui::Key::F12)] {
        let dir = scratch(name);
        let path = dir.join("Mix.wav");
        let mut h = harness();
        assert!(h.state().engine.session().tracks.iter().all(|track| !track.mixer.record_arm));
        bounce_from_dialog(&mut h, &path);
        h.key_press_modifiers(modifiers, key);
        h.run_steps(2);
        finish_bounce(&mut h);
        assert!(path.exists(), "{name} lost the mix: {}", h.state().ui.status);
        assert!(!h.state().engine.transport.recording);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_bounce_runs_beside_imports_but_not_over_a_file_one_is_to_read() {
    let dir = scratch("bounce-beside-import");
    let (source, mix) = (dir.join("Source.wav"), dir.join("Mix.wav"));
    let mut h = harness();
    let app = h.state_mut();
    app.run("file.bounce_mix", json!({"path": source, "start": 0, "end": 1024})).unwrap();
    let original = std::fs::read(&source).unwrap();
    let source_count = app.engine.session().sources.len();
    soundcraft_ui_egui::import::start(app, json!({"path": source}));
    assert!(!soundcraft_ui_egui::bounce::start(app, &json!({"path": source, "replace": true, "start": 0, "end": 2048})));
    assert!(app.bounce.is_none());
    assert_eq!(std::fs::read(&source).unwrap(), original);
    // Another destination bounces with that import waiting, and takes one more meanwhile.
    assert!(soundcraft_ui_egui::bounce::start(app, &json!({"path": mix, "start": 0, "end": 1024})));
    soundcraft_ui_egui::import::start(app, json!({"path": source}));
    assert_eq!(app.engine.session().sources.len(), source_count);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while h.state().bounce.is_some() || h.state().imports.busy() {
        assert!(std::time::Instant::now() < deadline, "the bounce or the imports never finished");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(mix.exists(), "{}", h.state().ui.status);
    assert_eq!(h.state().engine.session().sources.len(), source_count + 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bounce_refused_during_a_take_keeps_the_dialog_and_its_settings() {
    let dir = scratch("bounce-refused-take");
    let path = dir.join("Mix.wav");
    let mut h = harness();
    let app = h.state_mut();
    app.engine.transport.recording = true;
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    if let Some(Dialog::Bounce { path: chosen, .. }) = &mut app.dialogs.open {
        *chosen = path.to_string_lossy().into_owned();
    }
    h.run_steps(2);
    h.get_by_label("Bounce").click();
    h.run_steps(3);
    assert!(h.state().bounce.is_none());
    let Some(Dialog::Bounce { path: kept, .. }) = &h.state().dialogs.open else { panic!("the Bounce dialog closed") };
    assert_eq!(Path::new(kept), path);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Space stops playback while the finished mix is being written: the key runs Play/Stop, and the publication
/// holds nothing back that stopping would meet.
#[test]
fn space_stops_playback_while_the_mix_is_being_written() {
    let dir = scratch("bounce-publish-space");
    let path = dir.join("Mix.wav");
    let mut h = harness();
    let app = h.state_mut();
    app.run("transport.play", json!({})).unwrap();
    h.run_steps(2);
    let app = h.state_mut();
    assert!(app.is_playing());
    soundcraft_ui_egui::bounce::start(app, &json!({"path": path, "start": 0, "end": 1024}));
    let mut frames = 0;
    while !h.state().bounce.as_ref().is_some_and(|job| job.is_publishing()) {
        assert!(h.state().bounce.is_some(), "{}", h.state().ui.status);
        h.step();
        frames += 1;
        assert!(frames < MAX_FRAMES);
    }
    // Only the UI pass takes the key: `logic` polls the worker, and could end the publication first.
    let space = egui::Event::Key { key: egui::Key::Space, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
    let ctx = h.ctx.clone();
    ctx.run_ui(egui::RawInput { events: vec![space], ..Default::default() }, |ui| h.state_mut().ui(ui)).textures_delta.clear();
    assert!(h.state().bounce.as_ref().is_some_and(|job| job.is_publishing()));
    h.run_steps(2);
    assert!(!h.state().is_playing(), "Space did not stop playback: {}", h.state().ui.status);
    finish_bounce(&mut h);
    assert!(path.exists(), "{}", h.state().ui.status);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn enter_in_the_file_field_starts_the_bounce() {
    let dir = scratch("bounce-file-enter");
    let file = dir.join("Mix.wav");
    let mut h = harness();
    let app = h.state_mut();
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    if let Some(Dialog::Bounce { path, .. }) = &mut app.dialogs.open {
        *path = file.to_string_lossy().into_owned();
    }
    h.run_steps(3);
    h.get_by_role_and_label(Role::TextInput, "File").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().dialogs.open.is_none());
    assert!(h.state().bounce.is_some(), "{}", h.state().ui.status);
    h.key_press(egui::Key::Escape);
    finish_bounce(&mut h);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn escape_from_the_keyboard_sample_rate_list_keeps_a_custom_rate() {
    let mut h = harness();
    let app = h.state_mut();
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    if let Some(Dialog::Bounce { sample_rate, .. }) = &mut app.dialogs.open {
        *sample_rate = 50_001;
    }
    h.run_steps(3);
    h.get_by_role_and_label(Role::ComboBox, "Sample Rate").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.query_by_label("48000 Hz").is_some(), "the rate list opened");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("48000 Hz").is_none());
    assert!(matches!(h.state().dialogs.open, Some(Dialog::Bounce { sample_rate: 50_001, .. })));
    assert!(h.state().bounce.is_none());
}
