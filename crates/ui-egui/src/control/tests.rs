use super::*;
use crate::Services;
use egui::{Color32, ColorImage, RawInput, Rect, ViewportCommand, ViewportId, ViewportInfo, pos2, vec2};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::Duration;

#[test]
fn agent_ui_state_mutations_are_refused_at_every_command_entry_point() {
    let scope = AgentScope { roots: AutomationRoots::none(), folders: json!({}) };
    let requests = [
        ("ui.set", json!({"show_about": true})),
        ("engine.execute", json!({"command": "ui.set", "params": {"show_about": true}})),
        ("command", json!({"command": "ui.set", "params": {"show_about": true}})),
        ("ui.menu.invoke", json!({"id": "ui.set"})),
        ("engine.execute", json!({"command": "ui.shortcut", "params": {"command": "session.save", "shortcut": null}})),
        ("ui.menu.invoke", json!({"id": "ui.shortcut"})),
        ("engine.execute", json!({"command": "ui.shortcut_set", "params": {"set": "SoundCraft"}})),
        ("command", json!({"command": "ui.shortcut_set"})),
        ("ui.menu.invoke", json!({"id": "ui.shortcut_set"})),
    ];
    for (method, params) in requests {
        let error = agent_refuses(method, &params, &scope).expect_err(method);
        assert!(error.contains("only the person"), "{method}: {error}");
    }
    assert!(agent_refuses("engine.execute", &json!({"command": "mix.volume"}), &scope).is_ok(), "unrelated agent commands remain available");
}

#[test]
fn direct_agent_ui_set_is_refused_before_mutation() {
    let mut app = app();
    let show_about_before = app.ui.show_about;
    let ctx = egui::Context::default();
    let scope = Arc::new(AgentScope { roots: AutomationRoots::none(), folders: json!({}) });
    let (reply, _receiver) = channel();
    let req = ControlRequest::for_agent("ui.set".into(), json!({"show_about": true}), reply, scope);
    let result = handle(&mut app, &ctx, &req).expect("direct method replies immediately");
    assert_eq!(result["ok"], false);
    assert_eq!(app.ui.show_about, show_about_before, "the denied patch does not alter local UI state");
}

/// A changed key is easy to miss, and the next press would run another command as the person's own.
#[test]
fn an_agent_cannot_change_the_persons_shortcuts() {
    let mut app = app();
    let scope = Arc::new(AgentScope { roots: AutomationRoots::none(), folders: json!({}) });
    let params = json!({"command": "ui.shortcut", "params": {"command": "session.save", "shortcut": "Cmd+Alt+K"}});
    let mut ask = |scope: Option<&Arc<AgentScope>>| {
        let (reply, _receiver) = channel();
        let req = match scope {
            Some(scope) => ControlRequest::for_agent("engine.execute".into(), params.clone(), reply, Arc::clone(scope)),
            None => ControlRequest::new("engine.execute", params.clone()).0,
        };
        let result = handle(&mut app, &egui::Context::default(), &req).expect("the method replies immediately");
        (result["ok"].clone(), app.ui.shortcuts.is_changed("session.save"))
    };
    assert_eq!(ask(Some(&scope)), (json!(false), false));
    assert_eq!(ask(None), (json!(true), true), "the person's own channel can");
}

#[test]
fn local_ui_state_command_remains_available() {
    let mut app = app();
    let result = crate::menus::run_ui_command(&mut app, "ui.set", &json!({"show_about": true}));
    assert!(result.is_some_and(|result| result.is_ok()));
    assert!(app.ui.show_about);
}

#[test]
fn implicit_plugin_automation_commands_wait_for_plugin_tries() {
    for (id, params) in [
        ("automation.write_to_current", json!({})),
        ("automation.write_to_current", json!({"track": 1})),
        ("automation.write_to_all", json!({})),
        ("automation.write_to_all", json!({"track": 1})),
        ("mix.instrument_param", json!({"track": 1, "param": "cutoff", "value": 0.5})),
        ("automation.set_point", json!({"track": 1, "param": "plugin:a:7", "at": 0, "value": 0.5})),
        ("mix.insert_params", json!({"track": 1, "slot": 0, "params": {}})),
    ] {
        assert!(control_command_waits_for_try(id, &params), "{id} {params}");
    }
    for (id, params) in
        [("automation.set_point", json!({"track": 1, "param": "volume", "at": 0, "value": 0.0})), ("mix.volume", json!({"track": 1, "db": -3.0}))]
    {
        assert!(!control_command_waits_for_try(id, &params), "{id} {params}");
    }
}

#[test]
fn inspecting_the_ui_tells_an_agent_nothing_of_where_drives_are_mounted() {
    let mut app = app();
    app.ui.media_catalog.mounts.insert(PathBuf::from("/media/drive/audio"), PathBuf::from("/media/drive"));
    let ctx = egui::Context::default();
    let scope = Arc::new(AgentScope { roots: AutomationRoots::none(), folders: json!({}) });
    let (reply, _receiver) = channel();
    let agent = ControlRequest::for_agent("ui.inspect".into(), json!({}), reply, scope);
    let seen = handle(&mut app, &ctx, &agent).expect("replies at once");
    assert!(seen["result"]["ui"]["media_catalog"].get("mounts").is_none(), "{seen}");
    let (own, _receiver) = ControlRequest::new("ui.inspect", json!({}));
    let seen = handle(&mut app, &ctx, &own).expect("replies at once");
    assert!(seen["result"]["ui"]["media_catalog"].get("mounts").is_some(), "the person's own channel sees it: {seen}");
}

/// A host frame with the given logical size and texture limit, native scale 1.0 and no events.
fn raw_input(width: f32, height: f32, max_texture_side: usize) -> RawInput {
    let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(width, height));
    let viewport = ViewportInfo { inner_rect: Some(rect), native_pixels_per_point: Some(1.0), ..Default::default() };
    RawInput {
        screen_rect: Some(rect),
        max_texture_side: Some(max_texture_side),
        viewports: [(ViewportId::ROOT, viewport)].into_iter().collect(),
        ..Default::default()
    }
}

/// A demo-backed app with no player, for control tests.
fn app() -> SoundApp {
    SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default())
}

/// Run one real UI pass: feed raw input, then logic and UI, dropping texture deltas the tests do not inspect.
fn frame(app: &mut SoundApp, ctx: &egui::Context, mut raw: RawInput) -> egui::FullOutput {
    app.raw_input_hook(ctx, &mut raw);
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    out
}

/// Run four frames so the first layout and demo state have settled.
fn warm(app: &mut SoundApp, ctx: &egui::Context) {
    for _ in 0..4 {
        let _ = frame(app, ctx, raw_input(800.0, 600.0, 8192));
    }
}

/// Run real UI passes until every queued scripted gesture has reached one and its reply is sent.
fn deliver_gestures(app: &mut SoundApp, ctx: &egui::Context) {
    for _ in 0..MAX_SYNTHETIC_EVENTS + 16 {
        if !gesture_pending(app) {
            return;
        }
        let _ = frame(app, ctx, raw_input(800.0, 600.0, 8192));
    }
}

/// Queue one screenshot request and install its receiver for [`drain`].
fn request(app: &mut SoundApp, path: Option<&PathBuf>) -> std::sync::mpsc::Receiver<Value> {
    let (tx, rx) = channel();
    let params = path.map_or_else(|| json!({}), |p| json!({"path": p}));
    let (req, reply) = ControlRequest::new("ui.screenshot", params);
    tx.send(req).unwrap();
    app.control_rx = Some(rx);
    reply
}

/// First screenshot callback emitted in this frame, if any.
fn take_callback(out: &egui::FullOutput) -> Option<egui::ScreenshotCallback> {
    take_callbacks(out).into_iter().next()
}

/// All screenshot callbacks emitted for the root viewport in this frame.
fn take_callbacks(out: &egui::FullOutput) -> Vec<egui::ScreenshotCallback> {
    out.viewport_output
        .get(&ViewportId::ROOT)
        .map(|o| {
            o.commands
                .iter()
                .filter_map(|c| match c {
                    ViewportCommand::Screenshot(cb) => Some(cb.clone()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A process-unique temporary PNG path for one test.
fn tmp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("soundcraft-shot-{}-{name}.png", std::process::id()))
}

/// A completed capture writes one file and returns its dimensions once; draining the single completion leaves no
/// further reply.
#[test]
fn a_screenshot_completes_once_and_writes_one_file() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    let path = tmp("success");
    let _ = std::fs::remove_file(&path);
    let reply = request(&mut a, Some(&path));
    let out = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    let callback = take_callback(&out).expect("the request is issued from the UI pass");
    callback.complete(Arc::new(ColorImage::filled([800, 600], Color32::RED)));
    let _ = ctx.run_logic(&raw_input(800.0, 600.0, 8192), |ctx| a.logic(ctx));
    let v = reply.try_recv().expect("one reply");
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["result"]["width"], 800);
    assert!(path.exists());
    assert!(reply.try_recv().is_err(), "a late callback must not produce a second reply");
    assert_eq!(pending_shot_count(&a), 0);
    let _ = std::fs::remove_file(&path);
}

/// A capture taken before a bounce publishes is written when its file is not the one published, also for a
/// client that may write only its own folder and read nothing: it can't be asked for again.
#[test]
fn a_capture_for_another_file_is_written_while_a_bounce_publishes() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    let dir = tempfile::tempdir().unwrap();
    let shot = dir.path().join("shot.png");
    // Keep the screenshot deadline independent of the wait for bounce publication.
    a.advance_test_clock(Duration::ZERO);
    let reply = request(&mut a, Some(&shot));
    let out = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    let callback = take_callback(&out).expect("the request is issued from the UI pass");
    let roots = AutomationRoots::new(&[], &[dir.path()]).unwrap().unwrap();
    for pending in &mut a.pending_shots {
        pending.roots = Some(roots.clone());
    }
    let mix = tempfile::tempdir().unwrap().keep().join("Mix.wav");
    crate::bounce::start(&mut a, &json!({"path": mix, "start": 0, "end": 1024}));
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !a.bounce.as_ref().is_some_and(|job| job.is_publishing()) {
        assert!(a.bounce.is_some() && std::time::Instant::now() < deadline, "{}", a.ui.status);
        crate::bounce::step(&mut a, &ctx);
    }
    callback.complete(Arc::new(ColorImage::filled([800, 600], Color32::RED)));
    drain_screenshots(&mut a, &ctx);
    let v = reply.try_recv().expect("one reply");
    assert_eq!(v["ok"], true, "{v}");
    assert!(shot.exists());
}

/// A callback after the deadline sends a timeout and must not create the requested file.
#[test]
fn a_callback_after_the_deadline_times_out_without_writing() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    let path = tmp("late");
    let reply = request(&mut a, Some(&path));
    let out = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    let callback = take_callback(&out).expect("issued");
    a.advance_test_clock(Duration::from_secs(9));
    callback.complete(Arc::new(ColorImage::filled([800, 600], Color32::RED)));
    let _ = ctx.run_logic(&raw_input(800.0, 600.0, 8192), |ctx| a.logic(ctx));
    let v = reply.try_recv().expect("one timeout reply");
    assert_eq!(v["ok"], false);
    assert!(v["error"].as_str().unwrap_or_default().contains("timed out"), "{v}");
    assert!(!path.exists(), "a late result must not create a file");
}

/// Replacing the document cancels a pending capture and frees its reservation without writing a file.
#[test]
fn a_session_change_cancels_the_request_and_releases_its_pixels() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    let path = tmp("document");
    let reply = request(&mut a, Some(&path));
    let out = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    let callback = take_callback(&out).expect("issued");
    a.doc_epoch = a.doc_epoch.wrapping_add(1);
    callback.complete(Arc::new(ColorImage::filled([800, 600], Color32::RED)));
    let _ = ctx.run_logic(&raw_input(800.0, 600.0, 8192), |ctx| a.logic(ctx));
    let v = reply.try_recv().expect("one cancellation reply");
    assert_eq!(v["ok"], false);
    assert!(v["error"].as_str().unwrap_or_default().contains("session changed"), "{v}");
    assert!(!path.exists());
}

/// Admission caps the queue at [`MAX_PENDING_SHOTS`]; the next request is refused before any capture is issued.
#[test]
fn admission_rejects_more_than_eight_pending_requests() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    for i in 0..MAX_PENDING_SHOTS {
        let (req, _reply) = ControlRequest::new("ui.screenshot", json!({}));
        admit(&mut a, &ctx, &req).unwrap_or_else(|e| panic!("request {i}: {e}"));
    }
    let (req, _reply) = ControlRequest::new("ui.screenshot", json!({}));
    let e = admit(&mut a, &ctx, &req).expect_err("the ninth request is rejected");
    assert_eq!(e, "screenshot queue full");
}

/// A single oversized viewport is refused, and aggregate accounting uses encode peak so two medium captures fit
/// while a third does not.
#[test]
fn admission_rejects_an_image_over_the_per_image_and_aggregate_budgets() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    let mut big = raw_input(5000.0, 5000.0, 8192);
    a.raw_input_hook(&ctx, &mut big);
    let (req, _reply) = ControlRequest::new("ui.screenshot", json!({}));
    let e = admit(&mut a, &ctx, &req).expect_err("5000x5000 does not fit 64 MiB");
    assert!(e.contains("too large"), "{e}");

    // 24 MB of pixels plus the PNG/base64 copies is about 84 MB of encode peak. Two fit the
    // 192 MiB aggregate; a third does not even though the retained images total only 72 MB.
    let mut medium = raw_input(3000.0, 2000.0, 8192);
    a.raw_input_hook(&ctx, &mut medium);
    for _ in 0..2 {
        let (req, _reply) = ControlRequest::new("ui.screenshot", json!({}));
        admit(&mut a, &ctx, &req).expect("two encode peaks fit the 192 MiB budget");
    }
    assert_eq!(a.pending_shots.iter().map(|s| s.image_bytes).sum::<usize>(), 2 * 3000 * 2000 * 4);
    assert!(a.pending_shots.iter().all(|s| s.reserved_bytes > s.image_bytes));
    let (req, _reply) = ControlRequest::new("ui.screenshot", json!({}));
    let e = admit(&mut a, &ctx, &req).expect_err("the third encode peak exceeds the aggregate");
    assert!(e.contains("budget"), "{e}");
}

/// A resize while a capture is in flight retries against the new geometry without writing the stale image.
#[test]
fn a_changed_window_retries_once_instead_of_writing_stale_pixels() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    let path = tmp("retry");
    let reply = request(&mut a, Some(&path));
    let out = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    let first = take_callback(&out).expect("issued at 800x600");
    // Resize while the capture is in flight: the completed 800x600 image is stale.
    let _ = frame(&mut a, &ctx, raw_input(1000.0, 600.0, 8192));
    first.complete(Arc::new(ColorImage::filled([800, 600], Color32::RED)));
    let _ = ctx.run_logic(&raw_input(1000.0, 600.0, 8192), |ctx| a.logic(ctx));
    assert_eq!(pending_shot_count(&a), 1, "the request was retried, not failed");
    let out = frame(&mut a, &ctx, raw_input(1000.0, 600.0, 8192));
    let second = take_callback(&out).expect("retried at 1000x600");
    second.complete(Arc::new(ColorImage::filled([1000, 600], Color32::BLUE)));
    let _ = ctx.run_logic(&raw_input(1000.0, 600.0, 8192), |ctx| a.logic(ctx));
    let v = reply.try_recv().expect("one success reply");
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["result"]["width"], 1000);
    let _ = std::fs::remove_file(&path);
}

/// A tiny partial image for a normal window is malformed, while a full-size image passes.
#[test]
fn a_truncated_image_is_malformed_not_a_successful_screenshot() {
    let tiny = ColorImage::filled([1, 1], Color32::RED);
    assert!(matches!(check_image(&tiny, [800, 600]), Err(ImageProblem::Malformed(_))));
    let full = ColorImage::filled([800, 600], Color32::RED);
    assert!(check_image(&full, [800, 600]).is_ok());
}

/// The byte bound allows the same one-pixel-per-axis tolerance as the dimension check; both encoding paths
/// reserve more than the image itself.
#[test]
fn the_byte_limit_tolerates_the_same_one_pixel_as_the_dimension_check() {
    let g = CaptureGeometry { points: egui::vec2(800.0, 600.0), pixels_per_point: 1.0, max_texture_side: 8192, focused: true };
    assert_eq!(g.reserved_bytes(), Some(800 * 600 * 4));
    assert!(g.encode_peak_bytes(true).unwrap_or(0) > g.reserved_bytes().unwrap_or(0), "base64 needs headroom");
    assert!(g.encode_peak_bytes(false).unwrap_or(0) > g.reserved_bytes().unwrap_or(0), "PNG encoding needs headroom");
    assert_eq!(g.tolerated_bytes(), Some(801 * 601 * 4), "one pixel more on each axis");
    let one_pixel_wider = ColorImage::filled([801, 600], Color32::RED);
    assert!(check_image(&one_pixel_wider, [800, 600]).is_ok(), "the staleness rule accepts it, so the byte limit must too");
}

/// A raw input without a texture limit uses egui's last known limit instead of inventing a smaller default.
#[test]
fn a_missing_max_texture_side_uses_the_last_known_limit() {
    let ctx = egui::Context::default();
    let mut first = ctx.run_ui(raw_input(400.0, 300.0, 8192), |_ui| {});
    first.textures_delta.clear();
    let mut raw = raw_input(400.0, 300.0, 8192);
    raw.max_texture_side = None;
    let g = CaptureGeometry::from_raw(&ctx, &raw).expect("geometry");
    assert_eq!(g.max_texture_side, 8192, "a missing field must not invent the 2048 fallback");
}

/// Zero-sized host geometry has no capturable size and is refused at admission.
#[test]
fn a_window_without_geometry_reports_no_capturable_size() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.host_geometry = Some(CaptureGeometry { points: egui::Vec2::ZERO, pixels_per_point: 1.0, max_texture_side: 8192, focused: true });
    let (req, _reply) = ControlRequest::new("ui.screenshot", json!({}));
    let e = admit(&mut a, &ctx, &req).expect_err("no capturable size");
    assert!(e.contains("no capturable size"), "{e}");
}

/// Recover and a session the browser read replace the document without `SoundApp::run`; both go
/// through `document_replaced`, so a pending capture is still canceled.
#[test]
fn a_document_replaced_outside_run_cancels_a_pending_capture() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    let reply = request(&mut a, None);
    let out = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    let callback = take_callback(&out).expect("issued");
    a.document_replaced();
    callback.complete(Arc::new(ColorImage::filled([800, 600], Color32::RED)));
    let _ = ctx.run_logic(&raw_input(800.0, 600.0, 8192), |ctx| a.logic(ctx));
    let v = reply.try_recv().expect("one cancellation reply");
    assert_eq!(v["ok"], false);
    assert!(v["error"].as_str().unwrap_or_default().contains("session changed"), "{v}");
}

/// The control connection sends one request at a time, but it can pipeline requests in one
/// write. A queued click must be applied (its reply delivered) before the following inspect and
/// screenshot run; otherwise the inspect reports the pre-click state and the screenshot captures
/// the old frame.
#[test]
fn a_queued_click_is_applied_before_a_following_inspect_and_screenshot() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    let kick = a.engine.session().track_by_name("Kick").expect("demo has Kick").id;
    assert!(!a.engine.session().track(kick).expect("kick").mixer.mute);
    let row = a.edit_layout.rows[0].1;
    // Mute is the fourth header key (Record, Input, Solo, Mute) at y=20, 16x16.
    let pos = egui::pos2(row[0] + 101.0 + 8.0, row[1] + 20.0 + 8.0);
    let (tx, rx) = channel();
    let (req, click_reply) = ControlRequest::new("ui.click", json!({"x": pos.x, "y": pos.y}));
    tx.send(req).unwrap();
    let (req, inspect_reply) = ControlRequest::new("session.inspect", json!({}));
    tx.send(req).unwrap();
    let path = tmp("ordered-gesture");
    let _ = std::fs::remove_file(&path);
    let (req, shot_reply) = ControlRequest::new("ui.screenshot", json!({"path": path}));
    tx.send(req).unwrap();
    a.control_rx = Some(rx);

    // The first pass admits only the click; the following requests stay queued.
    let out = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    assert!(take_callbacks(&out).is_empty(), "no capture before the click was delivered");
    assert!(click_reply.try_recv().is_err(), "click is not acknowledged yet");
    assert!(inspect_reply.try_recv().is_err(), "inspect must wait for the click");
    assert_eq!(pending_shot_count(&a), 0);

    // A click is a move, press and release: one event per UI pass.
    let mut clicked = None;
    for _ in 0..5 {
        let out = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
        assert!(take_callbacks(&out).is_empty(), "capture cannot jump the click");
        if let Ok(v) = click_reply.try_recv() {
            clicked = Some(v);
            break;
        }
    }
    let clicked = clicked.expect("the click reply arrives after all three events were applied");
    assert_eq!(clicked["ok"], true, "{clicked}");
    assert!(a.engine.session().track(kick).expect("kick").mixer.mute, "the click changed the track before its reply");

    // Now the next pass may run the inspect and admit the screenshot.
    let out = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    let inspect = inspect_reply.try_recv().expect("inspect runs after the click");
    let kick_state = inspect["result"]["tracks"]
        .as_array()
        .and_then(|tracks| tracks.iter().find(|t| t["id"] == json!(kick.0)))
        .expect("Kick in the inspected session");
    assert_eq!(kick_state["mute"], true, "inspect saw the clicked state");
    let callback = take_callback(&out).expect("the screenshot is admitted only after the click");
    callback.complete(Arc::new(ColorImage::filled([800, 600], Color32::BLUE)));
    let _ = ctx.run_logic(&raw_input(800.0, 600.0, 8192), |ctx| a.logic(ctx));
    let shot = shot_reply.try_recv().expect("one screenshot reply");
    assert_eq!(shot["ok"], true, "{shot}");
    assert!(path.exists());
    let _ = std::fs::remove_file(&path);
}

/// Each capture slot is bounded by its request's own reservation, not the 64 MiB ceiling: a
/// small request cannot retain a full-size image and blow the documented aggregate budget.
#[test]
fn a_capture_slot_is_bounded_by_its_own_reservation() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    let (tx, rx) = channel();
    let (req, first) = ControlRequest::new("ui.screenshot", json!({}));
    tx.send(req).unwrap();
    let (req, second) = ControlRequest::new("ui.screenshot", json!({}));
    tx.send(req).unwrap();
    a.control_rx = Some(rx);
    let out = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    let mut calls = take_callbacks(&out).into_iter();
    let oversized = calls.next().expect("the first admitted capture is issued");
    let valid = calls.next().expect("the second admitted capture is issued");
    assert!(calls.next().is_none(), "no extra captures");
    assert_eq!(pending_shot_count(&a), 2);
    // 12 MB is under the old 64 MiB slot bound but far over this request's ~1.9 MB image.
    oversized.complete(Arc::new(ColorImage::filled([2000, 1500], Color32::RED)));
    let _ = ctx.run_logic(&raw_input(800.0, 600.0, 8192), |ctx| a.logic(ctx));
    let v = first.try_recv().expect("oversized completion has one reply");
    assert_eq!(v["ok"], false, "{v}");
    assert!(v["error"].as_str().unwrap_or_default().contains("per-image limit"), "{v}");
    assert_eq!(pending_shot_count(&a), 1, "the oversized image was released, the other request kept");
    valid.complete(Arc::new(ColorImage::filled([800, 600], Color32::BLUE)));
    let _ = ctx.run_logic(&raw_input(800.0, 600.0, 8192), |ctx| a.logic(ctx));
    let v = second.try_recv().expect("the valid capture still succeeds");
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(pending_shot_count(&a), 0, "no reservation or image outlives its reply");
}

/// Overflowing dimensions and a pixel-count mismatch are errors, not allocation overflows.
#[test]
fn png_bytes_checks_its_dimensions_and_allocation() {
    let huge = ColorImage { size: [usize::MAX, 2], source_size: egui::vec2(0.0, 0.0), pixels: Vec::new() };
    assert!(png_bytes(&huge).is_err(), "an overflowing size is an error, not a capacity overflow");
    let mismatched = ColorImage { size: [4, 4], source_size: egui::vec2(4.0, 4.0), pixels: vec![Color32::RED; 3] };
    assert!(png_bytes(&mismatched).is_err(), "a short pixel buffer is rejected before it is copied");
}

/// The synthetic event queue and text payload are bounded; a queued text gesture is acknowledged only after a UI
/// pass applies it.
#[test]
fn control_input_queues_and_text_are_bounded() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.synthetic = (0..MAX_SYNTHETIC_EVENTS).map(|_| egui::Event::PointerMoved(egui::pos2(0.0, 0.0))).collect();
    let (req, _reply) = ControlRequest::new("ui.move", json!({"x": 1.0, "y": 2.0}));
    let v = handle(&mut a, &ctx, &req).expect("the refusal replies immediately");
    assert_eq!(v["ok"], false, "{v}");
    assert!(v["error"].as_str().unwrap_or_default().contains("queue full"), "{v}");
    assert_eq!(a.synthetic.len(), MAX_SYNTHETIC_EVENTS, "a refused request queues nothing");

    a.synthetic.clear();
    let text = "x".repeat(MAX_CONTROL_TEXT_BYTES + 1);
    let (req, _reply) = ControlRequest::new("ui.text", json!({"text": text}));
    let v = handle(&mut a, &ctx, &req).expect("the refusal replies immediately");
    assert_eq!(v["ok"], false, "{v}");
    assert!(a.synthetic.is_empty(), "an oversized text request queues no event");

    let (req, reply) = ControlRequest::new("ui.text", json!({"text": "x"}));
    assert!(handle(&mut a, &ctx, &req).is_none(), "text is acknowledged only after delivery");
    assert!(reply.try_recv().is_err());
    deliver_gestures(&mut a, &ctx);
    let v = reply.try_recv().expect("text reply arrives after its event was applied");
    assert_eq!(v["ok"], true, "{v}");
}

/// A path over the retained-path limit is refused before a screenshot request is queued.
#[test]
fn a_very_long_screenshot_path_is_refused_before_it_is_retained() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    let path = "x".repeat(MAX_SHOT_PATH_BYTES + 1);
    let (req, _reply) = ControlRequest::new("ui.screenshot", json!({"path": path}));
    let e = admit(&mut a, &ctx, &req).expect_err("the path exceeds the retained-path limit");
    assert!(e.contains("path longer"), "{e}");
    assert_eq!(pending_shot_count(&a), 0);
}

/// An expired undelivered gesture is canceled with one reply, drops its events and does not block the next
/// request.
#[test]
fn an_undelivered_gesture_is_canceled_without_wedging_the_next_request() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    let (req, reply) = ControlRequest::new("ui.click", json!({"x": 10.0, "y": 10.0}));
    assert!(handle(&mut a, &ctx, &req).is_none(), "the click waits for a UI pass");
    a.advance_test_clock(Duration::from_secs(16));
    expire_gestures(&mut a, &ctx);
    let v = reply.try_recv().expect("the canceled gesture has exactly one reply");
    assert_eq!(v["ok"], false, "{v}");
    assert!(v["error"].as_str().unwrap_or_default().contains("not delivered"), "{v}");
    assert!(a.synthetic.is_empty(), "canceled events are dropped");
    assert!(a.synthetic_batch.is_none());
    // The control channel is not wedged: the next request runs normally.
    let (req, reply) = ControlRequest::new("session.inspect", json!({}));
    let v = handle(&mut a, &ctx, &req).expect("inspect replies immediately");
    assert_eq!(v["ok"], true, "{v}");
    assert!(reply.try_recv().is_err(), "handle returns the reply for drain to send");
}

/// A request whose sender gave up on it before it started does not run, also when it waited behind a scripted
/// gesture, and the request after it does.
#[test]
fn a_request_its_sender_gave_up_on_is_skipped() {
    for behind_a_gesture in [false, true] {
        let (mut a, ctx) = (app(), egui::Context::default());
        crate::framework::install_headless(&ctx);
        warm(&mut a, &ctx);
        let session = soundcraft_engine::inspect::session(&a.engine, true);
        let undo = a.engine.undo_history();
        let (tx, rx) = channel();
        a.control_rx = Some(rx);
        if behind_a_gesture {
            tx.send(ControlRequest::new("ui.move", json!({"x": 10.0, "y": 10.0})).0).unwrap();
            drain(&mut a, &ctx);
            assert!(gesture_pending(&a), "the move waits for a UI pass");
        }
        let (req, reply) = ControlRequest::new("engine.execute", json!({"command": "track.new", "params": {"count": 1}}));
        let dispatch = req.dispatch.clone();
        tx.send(req).unwrap();
        let (req, next) = ControlRequest::new("session.inspect", json!({"detail": "full"}));
        tx.send(req).unwrap();
        if behind_a_gesture {
            drain(&mut a, &ctx);
        }
        let told = dispatch.give_up();
        assert!(told.contains("not run"), "behind a gesture: {behind_a_gesture}: {told}");
        drop(reply);

        deliver_gestures(&mut a, &ctx);
        drain(&mut a, &ctx);
        let v = next.try_recv().expect("the next request runs");
        assert!(v["result"] == session, "behind a gesture: {behind_a_gesture}: the abandoned request changed the session");
        assert_eq!(a.engine.undo_history(), undo, "behind a gesture: {behind_a_gesture}: Undo gained the abandoned request");
    }
}

/// Whatever ends a take (Stop, Record again, a locate) and a command that waits for the take, sent together: the
/// command runs once the take has ended, instead of being refused.
#[test]
fn a_command_sent_right_after_stop_runs_once_the_take_has_ended() {
    use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
    for (ends, params) in
        [("transport.stop", json!({})), ("transport.toggle", json!({})), ("transport.record", json!({})), ("transport.locate", json!({"at": 0}))]
    {
        let mut a = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        a.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        let keys = a.engine.session().tracks[0].id;
        a.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
        a.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        a.run("transport.record", json!({})).unwrap();
        a.handle_transport(0.0);
        assert!(a.engine.transport.recording);
        a.midi_take.push(RecordedMidi { at: 2_400, port: 0, status: 0x90, data1: 60, data2: 100, arrived: 0, echo: false });
        a.midi_take.push(RecordedMidi { at: 4_800, port: 0, status: 0x80, data1: 60, data2: 0, arrived: 0, echo: false });
        a.handle_transport(0.5);

        let (tx, rx) = channel();
        a.control_rx = Some(rx);
        let send = |cmd: &str, params: Value| {
            let (req, reply) = ControlRequest::new("engine.execute", json!({"command": cmd, "params": params}));
            tx.send(req).unwrap();
            reply
        };
        let refused = send("track.new", json!({"name": "Too early", "kind": "audio", "format": "mono"}));
        let ended = send(ends, params);
        let made = send("track.new", json!({"name": "After", "kind": "audio", "format": "mono"}));
        for _ in 0..3 {
            let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
        }
        let refused = refused.try_recv().unwrap();
        assert!(refused["error"].as_str().is_some_and(|e| e.contains("stop recording first")), "{ends}: before it, still refused: {refused}");
        assert_eq!(ended.try_recv().unwrap()["ok"], true, "{ends}");
        let made = made.try_recv().unwrap();
        assert_eq!(made["ok"], true, "{ends}: {made}");
        assert!(!a.engine.transport.recording, "{ends}");
        assert_eq!(a.engine.session().track(keys).map(|t| t.clips().len()), Some(1), "{ends}: the take is placed");
        assert!(a.engine.session().track_by_name("After").is_some(), "{ends}");
    }
}

/// A gesture that started and is answered after a later UI pass can still apply, so a sender that stops waiting for
/// it is not told that it did not run.
#[test]
fn a_started_gesture_given_up_on_may_still_apply() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    let (tx, rx) = channel();
    a.control_rx = Some(rx);
    let (req, reply) = ControlRequest::new("ui.move", json!({"x": 10.0, "y": 10.0}));
    let dispatch = req.dispatch.clone();
    tx.send(req).unwrap();
    drain(&mut a, &ctx);
    assert!(reply.try_recv().is_err(), "the move is answered after a UI pass");
    let told = dispatch.give_up();
    assert!(told.contains("may still apply"), "{told}");
}

/// An expired scripted click sends no synthetic release, so it cannot click or drop, and a fresh click still
/// works.
#[test]
fn a_timed_out_consumed_press_cancels_without_clicking_and_the_next_click_works() {
    for expires_after_hook in [false, true] {
        let (mut a, ctx) = (app(), egui::Context::default());
        crate::framework::install_headless(&ctx);
        a.advance_test_clock(Duration::ZERO);
        warm(&mut a, &ctx);
        let kick = a.engine.session().track_by_name("Kick").unwrap().id;
        let row = a.edit_layout.rows[0].1;
        let pos = pos2(row[0] + 109.0, row[1] + 28.0);
        let (req, reply) = ControlRequest::new("ui.click", json!({"x": pos.x, "y": pos.y}));
        assert!(handle(&mut a, &ctx, &req).is_none());
        let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192)); // move
        let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192)); // press
        assert!(ctx.input(|i| i.pointer.primary_down()), "the real egui pass consumed the scripted press");
        assert!(!a.engine.session().track(kick).unwrap().mixer.mute);
        assert!(reply.try_recv().is_err(), "the release is still pending");

        if expires_after_hook {
            // The deadline can cross after the hook handed egui the release but before logic
            // and widgets run. That pass must not turn a timed-out gesture into a click.
            let mut raw = raw_input(800.0, 600.0, 8192);
            a.raw_input_hook(&ctx, &mut raw);
            a.advance_test_clock(Duration::from_secs(16));
            let mut out = ctx.run_ui(raw, |ui| {
                a.logic(ui.ctx());
                a.ui(ui);
            });
            out.textures_delta.clear();
        } else {
            a.advance_test_clock(Duration::from_secs(16));
            let _ = ctx.run_logic(&raw_input(800.0, 600.0, 8192), |ctx| a.logic(ctx));
        }
        let canceled = reply.try_recv().expect("one cancellation reply");
        assert_eq!(canceled["ok"], false, "{canceled}");
        let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
        assert!(!ctx.input(|i| i.pointer.any_down() || i.pointer.any_released()), "canceling is not a synthetic release");
        assert!(ctx.dragged_id().is_none());
        assert!(ctx.drag_stopped_id().is_none(), "canceling cannot dispatch a drop");
        assert!(!a.engine.session().track(kick).unwrap().mixer.mute, "the abandoned release never clicks Mute");
        assert!(reply.try_recv().is_err(), "the canceled gesture replies once");

        let (req, reply) = ControlRequest::new("ui.click", json!({"x": pos.x, "y": pos.y}));
        assert!(handle(&mut a, &ctx, &req).is_none());
        deliver_gestures(&mut a, &ctx);
        assert_eq!(reply.try_recv().unwrap()["ok"], true);
        assert!(a.engine.session().track(kick).unwrap().mixer.mute, "a completed click still works normally");
        assert!(!a.synthetic_pointer_active && !a.cancel_synthetic_pointer);
    }
}

#[test]
fn a_scripted_click_holds_its_modifiers_until_its_release_and_no_longer() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.advance_test_clock(Duration::ZERO);
    warm(&mut a, &ctx);
    let row = a.edit_layout.rows[0].1;
    let pos = pos2(row[0] + 109.0, row[1] + 28.0);
    let click = json!({"x": pos.x, "y": pos.y, "alt": true});
    let muted = |a: &SoundApp| a.engine.session().tracks.iter().filter(|t| t.mixer.mute).count();

    let mut held = raw_input(800.0, 600.0, 8192);
    held.events.push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
    let _ = frame(&mut a, &ctx, held);
    let (req, reply) = ControlRequest::new("ui.click", click.clone());
    assert!(handle(&mut a, &ctx, &req).is_none());
    deliver_gestures(&mut a, &ctx);
    assert_eq!(reply.try_recv().unwrap()["ok"], true);
    assert!(muted(&a) > 1, "Alt-click on Mute mutes every track, a plain click one");
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    let (now, told) = ctx.input(|i| (i.modifiers, i.events.contains(&egui::Event::ModifiersChanged(egui::Modifiers::SHIFT))));
    assert_eq!((now, told), (egui::Modifiers::SHIFT, true), "after the click, as an event for those who follow events");

    let (req, reply) = ControlRequest::new("ui.click", click);
    assert!(handle(&mut a, &ctx, &req).is_none());
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    assert!(ctx.input(|i| i.pointer.primary_down() && i.modifiers.alt), "the press holds Alt");
    a.advance_test_clock(Duration::from_secs(16));
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    assert_eq!(reply.try_recv().unwrap()["ok"], false, "the click expired before its release");
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    assert_eq!(ctx.input(|i| i.modifiers), egui::Modifiers::SHIFT, "after the expired click");
}

#[test]
fn a_scripted_drag_holds_its_modifiers_while_it_moves() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    let (req, _reply) = ControlRequest::new("ui.drag", json!({"x": 300.0, "y": 300.0, "to_x": 400.0, "to_y": 320.0, "steps": 4, "shift": true}));
    assert!(handle(&mut a, &ctx, &req).is_none());
    let mut down = 0;
    while gesture_pending(&a) {
        let mut raw = raw_input(800.0, 600.0, 8192);
        raw.events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        let _ = frame(&mut a, &ctx, raw);
        if ctx.input(|i| i.pointer.primary_down()) {
            down += 1;
            assert!(ctx.input(|i| i.modifiers.shift), "pass {down} of the drag");
        }
    }
    assert!(down > 1, "the drag spans passes");
}

#[test]
fn a_scripted_ctrl_press_is_delivered_as_the_button_a_mouse_gives() {
    use egui::os::OperatingSystem::{Mac, Windows};
    for (os, alt, secondary) in [(Mac, false, true), (Mac, true, false), (Windows, false, false)] {
        for method in ["ui.click", "ui.drag"] {
            let (mut a, ctx) = (app(), egui::Context::default());
            ctx.set_os(os);
            crate::framework::install_headless(&ctx);
            warm(&mut a, &ctx);
            let at = json!({"x": 300.0, "y": 300.0, "to_x": 340.0, "to_y": 300.0, "ctrl": true, "alt": alt});
            let (req, reply) = ControlRequest::new(method, at);
            assert!(handle(&mut a, &ctx, &req).is_none());
            let mut held = Vec::new();
            for _ in 0..64 {
                if !gesture_pending(&a) {
                    break;
                }
                let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
                held.extend(ctx.input(|i| i.pointer.any_down().then(|| i.pointer.secondary_down())));
            }
            assert_eq!(reply.try_recv().map(|r| r["ok"] == true), Ok(true), "{method} on {os:?}, alt {alt}");
            assert!(!held.is_empty() && held.iter().all(|s| *s == secondary), "{method} on {os:?}, alt {alt}: {held:?}");
        }
    }
}

/// An expired scripted shortcut never reaches widgets or end-of-pass handling, while a simultaneous host shortcut
/// still runs and a later script succeeds.
#[test]
fn a_timed_out_scripted_key_does_not_run_and_the_next_key_works() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.advance_test_clock(Duration::ZERO);
    warm(&mut a, &ctx);
    a.run("track.new", json!({"count": 1, "format": "stereo"})).unwrap();
    let depth = a.engine.undo_history().len();
    assert!(depth > 0, "the test needs an undoable edit");
    let (req, reply) = ControlRequest::new("ui.key", json!({"key": "z", "cmd": true}));
    assert!(handle(&mut a, &ctx, &req).is_none());
    assert!(gesture_pending(&a), "the key waits for the framework to run it");

    // The deadline crosses before any pass ran the key.
    a.advance_test_clock(Duration::from_secs(16));
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    let canceled = reply.try_recv().expect("one cancellation reply");
    assert_eq!(canceled["ok"], false, "{canceled}");
    assert!(!gesture_pending(&a));
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    assert_eq!(a.engine.undo_history().len(), depth, "the expired key must not run its shortcut, now or later");

    // A fresh key after the timeout still works and runs exactly once.
    let (req, reply) = ControlRequest::new("ui.key", json!({"key": "z", "cmd": true}));
    assert!(handle(&mut a, &ctx, &req).is_none());
    deliver_gestures(&mut a, &ctx);
    assert_eq!(reply.try_recv().unwrap()["ok"], true);
    assert_eq!(a.engine.undo_history().len(), depth - 1, "a completed key still undoes exactly once");
}

/// A scripted key whose press was delivered but whose release had not run when it timed out must
/// not leave the key or its modifier held.
#[test]
fn a_key_timed_out_between_its_press_and_release_leaves_nothing_held() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.advance_test_clock(Duration::ZERO);
    warm(&mut a, &ctx);
    let (req, _reply) = ControlRequest::new("ui.key", json!({"key": "a", "shift": true}));
    assert!(handle(&mut a, &ctx, &req).is_none());
    // One pass delivers the press; the release is the request's next step.
    let mut pressed = false;
    for _ in 0..8 {
        let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
        if ctx.input(|i| i.keys_down.contains(&egui::Key::A)) {
            pressed = true;
            break;
        }
    }
    assert!(pressed, "the press reached a pass before the release");
    a.advance_test_clock(Duration::from_secs(16));
    for _ in 0..4 {
        let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    }
    assert!(!gesture_pending(&a));
    assert!(ctx.input(|i| !i.keys_down.contains(&egui::Key::A) && !i.modifiers.shift), "the expired key and its modifier are released");
}

/// The framework takes Escape out of egui's event list; the key is still acknowledged.
#[test]
fn a_scripted_escape_is_acknowledged() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.advance_test_clock(Duration::ZERO);
    warm(&mut a, &ctx);
    let (req, reply) = ControlRequest::new("ui.key", json!({"key": "Escape"}));
    assert!(handle(&mut a, &ctx, &req).is_none());
    deliver_gestures(&mut a, &ctx);
    assert_eq!(reply.try_recv().expect("an acknowledgement")["ok"], true);
}

/// Current timeline zoom, horizontal scroll and vertical scroll, compared before and after a gesture.
fn view(a: &SoundApp) -> (f64, i64, f32) {
    let zoom = a.engine.session().edit.zoom;
    (zoom.samples_per_px, zoom.scroll, a.edit_layout.scroll_y)
}

/// The centre of the edit window's timeline.
fn timeline_center(a: &SoundApp) -> egui::Pos2 {
    let [x0, y0, x1, y1] = a.edit_layout.timeline;
    pos2((x0 + x1) * 0.5, (y0 + y1) * 0.5)
}

/// A host keyboard event with no modifiers; `pressed` selects press or release.
fn host_key(key: egui::Key, pressed: bool) -> egui::Event {
    egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE }
}

/// The same physical wheel notch `ui.scroll {dy:-30, unit:"line", steps:1}` queues.
fn host_line_wheel(dy: f32) -> egui::Event {
    egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, dy),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    }
}

/// A wheel batch that expires after the hook already handed it to egui must not scroll. Draining
/// its event is not enough: egui has folded it into `smooth_scroll_delta` and the wheel smoothing
/// state that continues on later frames. The pass input is replayed from before the injection, so
/// the stale notch is gone while a simultaneous host key still arrives and later input still works.
#[test]
fn a_timed_out_scripted_scroll_after_the_hook_does_not_scroll_or_keep_smoothing() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.advance_test_clock(Duration::ZERO);
    warm(&mut a, &ctx);
    // Make the track area overflow so a real wheel would actually move the view.
    a.run("track.new", json!({"count": 20, "format": "stereo"})).unwrap();
    warm(&mut a, &ctx);
    let at = timeline_center(&a);
    let before = view(&a);

    let (req, reply) = ControlRequest::new("ui.scroll", json!({"x": at.x, "y": at.y, "dy": -30.0, "unit": "line", "steps": 1}));
    assert!(handle(&mut a, &ctx, &req).is_none(), "the reply waits for delivery");
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192)); // the hover move is its own batch
    assert!(a.synthetic_batch.is_none());
    assert_eq!(a.synthetic.len(), 1, "the wheel event is next");

    let mut raw = raw_input(800.0, 600.0, 8192);
    raw.events.push(host_key(egui::Key::F24, true));
    a.raw_input_hook(&ctx, &mut raw);
    assert!(a.synthetic_batch.as_ref().is_some_and(|b| b.iter().any(|e| matches!(e, egui::Event::MouseWheel { .. }))));
    assert!(a.input_before_scroll.is_some(), "the pre-injection input was saved for a possible expiry");

    // The deadline crosses after the hook handed the wheel to egui but before logic and widgets.
    a.advance_test_clock(Duration::from_secs(16));
    let mut out = ctx.run_ui(raw, |ui| {
        a.logic(ui.ctx());
        a.ui(ui);
    });
    out.textures_delta.clear();

    let canceled = reply.try_recv().expect("one cancellation reply");
    assert_eq!(canceled["ok"], false, "{canceled}");
    assert!(a.synthetic_batch.is_none(), "the expired batch is dropped");
    assert!(!a.cancel_synthetic_scroll);
    assert_eq!(view(&a), before, "the expired wheel must not scroll");
    assert!(ctx.input(|i| i.keys_down.contains(&egui::Key::F24)), "a host key pressed in the same pass survives");
    assert!(
        ctx.input(|i| i.raw.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::F24, pressed: true, .. }))),
        "the host key event is kept in the pass input"
    );
    assert!(
        !ctx.input(|i| i.raw.events.iter().any(|e| matches!(e, egui::Event::MouseWheel { .. }))),
        "the expired wheel is gone from the pass input"
    );
    assert!(
        !ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::MouseWheel { .. }))),
        "no wheel event reaches widgets or egui's aggregates"
    );

    // Its smoothing state must not keep scrolling in later frames either.
    let mut release = raw_input(800.0, 600.0, 8192);
    release.events.push(host_key(egui::Key::F24, false));
    let _ = frame(&mut a, &ctx, release);
    assert!(!ctx.input(|i| i.keys_down.contains(&egui::Key::F24)), "the host release still applies");
    for _ in 0..12 {
        let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    }
    assert_eq!(view(&a), before, "canceling cannot leave egui smoothing the stale notch");

    // The control chain is not wedged and the next gesture applies exactly once.
    let (req, reply) = ControlRequest::new("ui.zoom", json!({"x": at.x, "y": at.y, "factor": 4.0, "steps": 1}));
    assert!(handle(&mut a, &ctx, &req).is_none());
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192)); // hover move
    deliver_gestures(&mut a, &ctx);
    assert_eq!(reply.try_recv().unwrap()["ok"], true);
    let after = view(&a);
    assert!((after.0 * 4.0 / before.0 - 1.0).abs() < 1e-4, "a later zoom works once: {} -> {}", before.0, after.0);
    for _ in 0..6 {
        let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    }
    assert!((view(&a).0 - after.0).abs() < 1e-9, "the later zoom is not replayed");
}

/// The same late expiry for a pinch `Zoom` event: no view change, a simultaneous host key is
/// kept, and a fresh zoom afterwards scales the view exactly once.
#[test]
fn a_timed_out_scripted_zoom_after_the_hook_does_not_zoom_and_the_next_zoom_works_once() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.advance_test_clock(Duration::ZERO);
    warm(&mut a, &ctx);
    let at = timeline_center(&a);
    let before = view(&a);

    let (req, reply) = ControlRequest::new("ui.zoom", json!({"x": at.x, "y": at.y, "factor": 4.0, "steps": 1}));
    assert!(handle(&mut a, &ctx, &req).is_none(), "the reply waits for delivery");
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192)); // the hover move is its own batch
    assert!(a.synthetic_batch.is_none());
    assert_eq!(a.synthetic.len(), 1, "the zoom event is next");

    let mut raw = raw_input(800.0, 600.0, 8192);
    raw.events.push(host_key(egui::Key::F24, true));
    a.raw_input_hook(&ctx, &mut raw);
    assert!(a.synthetic_batch.as_ref().is_some_and(|b| b.iter().any(|e| matches!(e, egui::Event::Zoom(_)))));
    a.advance_test_clock(Duration::from_secs(16));
    let mut out = ctx.run_ui(raw, |ui| {
        a.logic(ui.ctx());
        a.ui(ui);
    });
    out.textures_delta.clear();

    let canceled = reply.try_recv().expect("one cancellation reply");
    assert_eq!(canceled["ok"], false, "{canceled}");
    assert_eq!(view(&a), before, "the expired pinch must not zoom");
    assert!(ctx.input(|i| i.keys_down.contains(&egui::Key::F24)), "a host key pressed in the same pass survives");
    assert!(
        ctx.input(|i| i.raw.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::F24, pressed: true, .. }))),
        "the host key event is kept in the pass input"
    );
    assert!(!ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Zoom(_)))), "no zoom event reaches widgets or egui's aggregates");
    assert!(!a.cancel_synthetic_scroll);

    let mut release = raw_input(800.0, 600.0, 8192);
    release.events.push(host_key(egui::Key::F24, false));
    let _ = frame(&mut a, &ctx, release);
    assert!(!ctx.input(|i| i.keys_down.contains(&egui::Key::F24)));
    for _ in 0..4 {
        let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    }
    assert_eq!(view(&a), before, "a later frame must not replay the expired pinch");

    let (req, reply) = ControlRequest::new("ui.zoom", json!({"x": at.x, "y": at.y, "factor": 4.0, "steps": 1}));
    assert!(handle(&mut a, &ctx, &req).is_none());
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192)); // hover move
    deliver_gestures(&mut a, &ctx);
    assert_eq!(reply.try_recv().unwrap()["ok"], true);
    let after = view(&a);
    assert!((after.0 * 4.0 / before.0 - 1.0).abs() < 1e-4, "a later zoom works once: {} -> {}", before.0, after.0);
    for _ in 0..4 {
        let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    }
    assert!((view(&a).0 - after.0).abs() < 1e-9, "the later zoom is not replayed");
}

/// After a drawn pass canceled an expired wheel, the next real wheel notch is often byte-for-byte
/// identical to the injected one. Retaining that run would make the next hook's fallback strip
/// the genuine host event. The real notch must still scroll.
#[test]
fn a_fresh_identical_host_wheel_after_a_drawn_expiry_is_not_swallowed() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.advance_test_clock(Duration::ZERO);
    warm(&mut a, &ctx);
    a.run("track.new", json!({"count": 20, "format": "stereo"})).unwrap();
    warm(&mut a, &ctx);
    let at = timeline_center(&a);
    let before = view(&a);

    let (req, reply) = ControlRequest::new("ui.scroll", json!({"x": at.x, "y": at.y, "dy": -30.0, "unit": "line", "steps": 1}));
    assert!(handle(&mut a, &ctx, &req).is_none());
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192)); // hover move
    let mut raw = raw_input(800.0, 600.0, 8192);
    a.raw_input_hook(&ctx, &mut raw);
    assert!(a.synthetic_batch.as_ref().is_some_and(|b| b.iter().any(|e| matches!(e, egui::Event::MouseWheel { .. }))));

    a.advance_test_clock(Duration::from_secs(16));
    let mut out = ctx.run_ui(raw, |ui| {
        a.logic(ui.ctx());
        a.ui(ui);
    });
    out.textures_delta.clear();
    assert_eq!(reply.try_recv().expect("one cancellation reply")["ok"], false);
    assert_eq!(view(&a), before, "the expired wheel did not scroll");
    assert!(a.injected_events.is_empty(), "the drawn pass consumed the retained injected run");

    // A genuine host notch with the exact same fields is delivered, not mistaken for that run.
    let mut host = raw_input(800.0, 600.0, 8192);
    host.events.push(host_line_wheel(-30.0));
    let _ = frame(&mut a, &ctx, host);
    for _ in 0..12 {
        let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    }
    assert_ne!(view(&a), before, "the fresh host wheel still scrolls after the expiry");
}

/// The replay snapshot starts from the pre-injection `InputState`, so a key the host held from an
/// earlier pass must remain down even though this pass's raw input has no new key event.
#[test]
fn a_host_key_held_across_passes_survives_a_replayed_scroll_cancel() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.advance_test_clock(Duration::ZERO);
    warm(&mut a, &ctx);
    a.run("track.new", json!({"count": 20, "format": "stereo"})).unwrap();
    warm(&mut a, &ctx);
    let at = timeline_center(&a);
    let before = view(&a);

    let mut held = raw_input(800.0, 600.0, 8192);
    held.events.push(host_key(egui::Key::F24, true));
    let _ = frame(&mut a, &ctx, held);
    assert!(ctx.input(|i| i.key_down(egui::Key::F24)), "the host key is held before the scroll pass");

    let (req, reply) = ControlRequest::new("ui.scroll", json!({"x": at.x, "y": at.y, "dy": -30.0, "unit": "line", "steps": 1}));
    assert!(handle(&mut a, &ctx, &req).is_none());
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192)); // hover move
    let mut raw = raw_input(800.0, 600.0, 8192); // no key event: F24 is still held
    a.raw_input_hook(&ctx, &mut raw);
    assert!(a.synthetic_batch.as_ref().is_some_and(|b| b.iter().any(|e| matches!(e, egui::Event::MouseWheel { .. }))));

    a.advance_test_clock(Duration::from_secs(16));
    let mut out = ctx.run_ui(raw, |ui| {
        a.logic(ui.ctx());
        a.ui(ui);
    });
    out.textures_delta.clear();
    assert_eq!(reply.try_recv().expect("one cancellation reply")["ok"], false);
    assert_eq!(view(&a), before, "the expired wheel did not scroll");
    assert!(ctx.input(|i| i.key_down(egui::Key::F24)), "the held host key survives the replay");

    let mut release = raw_input(800.0, 600.0, 8192);
    release.events.push(host_key(egui::Key::F24, false));
    let _ = frame(&mut a, &ctx, release);
    assert!(!ctx.input(|i| i.key_down(egui::Key::F24)), "the release still applies");
}

/// A scripted wheel that a widget consumed before the acknowledgement leaves the batch pending.
/// If the deadline then crosses in a discarded rerun, replaying the first pass's host raw would
/// dispatch its real Cmd+Z a second time. The later pass must not replay that input.
#[test]
fn an_expiry_in_a_discarded_pass_does_not_replay_host_events() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.advance_test_clock(Duration::ZERO);
    warm(&mut a, &ctx);
    a.run("track.new", json!({"count": 1, "format": "stereo"})).unwrap();
    warm(&mut a, &ctx);
    let depth = a.engine.undo_history().len();
    assert!(depth > 0, "the test needs an undoable edit");
    let at = timeline_center(&a);

    let (req, reply) = ControlRequest::new("ui.scroll", json!({"x": at.x, "y": at.y, "dy": -30.0, "unit": "line", "steps": 1}));
    assert!(handle(&mut a, &ctx, &req).is_none());
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192)); // hover move
    let mut raw = raw_input(800.0, 600.0, 8192);
    let command = egui::Modifiers { command: true, ..egui::Modifiers::NONE };
    raw.events.push(egui::Event::Key { key: egui::Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: command });
    raw.events.push(egui::Event::Key { key: egui::Key::Z, physical_key: None, pressed: false, repeat: false, modifiers: command });
    a.raw_input_hook(&ctx, &mut raw);
    assert!(a.synthetic_batch.as_ref().is_some_and(|b| b.iter().any(|e| matches!(e, egui::Event::MouseWheel { .. }))));

    let mut passes = 0;
    let mut out = ctx.run_ui(raw, |ui| {
        passes += 1;
        if passes == 2 {
            // The deadline crosses only on the rerun, after the first pass ran its host shortcut.
            a.advance_test_clock(Duration::from_secs(16));
        }
        a.logic(ui.ctx());
        if passes == 1 {
            // Another widget consumed the injected wheel from the pass input, so the batch is
            // still pending when the first pass asks for a discard.
            ui.ctx().input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::MouseWheel { .. })));
            ui.ctx().request_discard("discard the pass whose wheel another widget consumed");
        }
        a.ui(ui);
    });
    out.textures_delta.clear();
    assert!(passes >= 2, "the regression must actually force a discarded pass");
    assert_eq!(reply.try_recv().expect("one cancellation reply")["ok"], false);
    assert_eq!(a.engine.undo_history().len(), depth - 1, "the real Cmd+Z ran once, not again on the rerun");
    assert!(a.injected_events.is_empty());
    assert!(a.input_before_scroll.is_none());
    assert!(a.synthetic_batch.is_none());
    assert!(
        !ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::MouseWheel { .. } | egui::Event::Key { key: egui::Key::Z, .. }))),
        "the rerun neither replays the wheel nor the first pass's host key"
    );
}

/// An expired track drag cancels without reordering tracks or dispatching a drop; a fresh drag still drops
/// normally.
#[test]
fn a_timed_out_track_drag_cancels_without_dropping_and_the_next_drag_works() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.advance_test_clock(Duration::ZERO);
    warm(&mut a, &ctx);
    let before: Vec<_> = a.engine.session().tracks.iter().map(|track| track.id).collect();
    let first = a.edit_layout.rows[0].1;
    let third = a.edit_layout.rows[2].1;
    let grab = pos2(first[0] + 40.0, first[1] + 12.0);
    let release = pos2(grab.x, third[1]);
    let params = json!({"x": grab.x, "y": grab.y, "to_x": release.x, "to_y": release.y, "steps": 2});
    let (req, reply) = ControlRequest::new("ui.drag", params.clone());
    assert!(handle(&mut a, &ctx, &req).is_none());
    for _ in 0..3 {
        // move, press, first drag motion; final motion/release remain queued
        let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    }
    assert!(ctx.input(|i| i.pointer.primary_down()));
    assert!(ctx.dragged_id().is_some(), "the real name plate is being dragged");
    a.advance_test_clock(Duration::from_secs(16));
    let _ = ctx.run_logic(&raw_input(800.0, 600.0, 8192), |ctx| a.logic(ctx));
    assert_eq!(reply.try_recv().unwrap()["ok"], false);
    let _ = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    assert!(!ctx.input(|i| i.pointer.any_down() || i.pointer.any_released()));
    assert!(ctx.dragged_id().is_none() && ctx.drag_stopped_id().is_none());
    assert!(a.gesture.is_none());
    assert_eq!(a.engine.session().tracks.iter().map(|track| track.id).collect::<Vec<_>>(), before, "canceling must not reorder tracks");

    let (req, reply) = ControlRequest::new("ui.drag", params);
    assert!(handle(&mut a, &ctx, &req).is_none());
    deliver_gestures(&mut a, &ctx);
    assert_eq!(reply.try_recv().unwrap()["ok"], true);
    let mut expected = before;
    expected.swap(0, 1);
    assert_eq!(a.engine.session().tracks.iter().map(|track| track.id).collect::<Vec<_>>(), expected, "a completed drag still drops normally");
    assert!(!ctx.input(|i| i.pointer.any_down()));
}

/// Windows and macOS report which mouse buttons are really down, and none is during a scripted drag.
#[test]
fn a_scripted_drag_lasts_until_its_release_where_the_system_reports_no_button_down() {
    use craft_window::system::{FakeSystem, HeldButtons};
    let (mut a, ctx) = (app(), egui::Context::default());
    let system = Arc::new(FakeSystem::new());
    system.set_buttons_held(Some(HeldButtons::NONE));
    crate::framework::install_with(&ctx, craft_host::target::ShellInfo::default(), system).unwrap();
    a.advance_test_clock(Duration::ZERO);
    warm(&mut a, &ctx);
    // A frame as the desktop app runs it: the runtime reads the system's buttons in `before_input`.
    let app_frame = |a: &mut SoundApp, ctx: &egui::Context, mut raw: RawInput| {
        a.raw_input_hook(ctx, &mut raw);
        a.before_input(ctx, &raw);
        let mut out = ctx.run_ui(raw, |ui| {
            a.logic(ui.ctx());
            a.ui(ui);
        });
        out.textures_delta.clear();
    };
    let order = |a: &SoundApp| a.engine.session().tracks.iter().map(|track| track.id).collect::<Vec<_>>();
    let before = order(&a);
    let (first, third) = (a.edit_layout.rows[0].1, a.edit_layout.rows[2].1);
    let params = json!({"x": first[0] + 40.0, "y": first[1] + 12.0, "to_x": first[0] + 40.0, "to_y": third[1], "steps": 6});

    let (req, reply) = ControlRequest::new("ui.drag", params.clone());
    assert!(handle(&mut a, &ctx, &req).is_none());
    for _ in 0..4 {
        app_frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    }
    assert!(ctx.input(|i| i.pointer.primary_down()), "the press holds while the pointer moves");
    a.advance_test_clock(Duration::from_secs(16));
    for _ in 0..3 {
        app_frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    }
    assert_eq!(reply.try_recv().unwrap()["ok"], false);
    assert!(!ctx.input(|i| i.pointer.any_down()), "a timed-out drag leaves no button held");
    assert_eq!(order(&a), before, "and drops nothing");

    let (req, reply) = ControlRequest::new("ui.drag", params);
    assert!(handle(&mut a, &ctx, &req).is_none());
    // Bounded like `deliver_gestures`: the frozen clock never expires a gesture that stays pending.
    for _ in 0..MAX_SYNTHETIC_EVENTS + 16 {
        if !gesture_pending(&a) {
            break;
        }
        app_frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    }
    assert_eq!(reply.try_recv().unwrap()["ok"], true);
    let mut moved = before;
    moved.swap(0, 1);
    assert_eq!(order(&a), moved, "the track lands where the drag let go");

    // Once the script is done, a press whose release the window missed ends as before.
    let press =
        egui::Event::PointerButton { pos: pos2(300.0, 300.0), button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE };
    let mut raw = raw_input(800.0, 600.0, 8192);
    raw.events.push(press);
    // The scripted gesture's grace, in which real pointer events are ignored, runs out first.
    for _ in 0..8 {
        app_frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    }
    app_frame(&mut a, &ctx, raw);
    assert!(ctx.input(|i| i.pointer.primary_down()));
    app_frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    assert!(!ctx.input(|i| i.pointer.primary_down()));
}

/// Wheel scrolls use line units and report `wheel`; point scrolls use trackpad phases and report `trackpad`, both
/// only after delivery.
#[test]
fn scroll_reports_the_wheel_and_trackpad_sources_after_delivery() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    let (req, reply) = ControlRequest::new("ui.scroll", json!({"x": 10.0, "y": 10.0, "dy": -30.0, "unit": "line", "steps": 2}));
    assert!(handle(&mut a, &ctx, &req).is_none(), "the reply waits for delivery");
    assert!(
        a.synthetic.iter().all(|e| matches!(e, egui::Event::PointerMoved(_) | egui::Event::MouseWheel { source: egui::MouseWheelSource::Wheel, .. }))
    );
    deliver_gestures(&mut a, &ctx);
    let v = reply.try_recv().expect("wheel scroll replies after its events were applied");
    assert_eq!(v["result"]["source"], "wheel");

    let (req, reply) = ControlRequest::new("ui.scroll", json!({"x": 10.0, "y": 10.0, "dy": -30.0, "steps": 2}));
    assert!(handle(&mut a, &ctx, &req).is_none(), "the reply waits for delivery");
    assert!(a.synthetic.iter().any(|e| matches!(e, egui::Event::MouseWheel { source: egui::MouseWheelSource::Trackpad, .. })));
    deliver_gestures(&mut a, &ctx);
    let v = reply.try_recv().expect("trackpad scroll replies after its events were applied");
    assert_eq!(v["result"]["source"], "trackpad");
}

/// Something that moves a step per notch, like an insert list, goes as far as the script asked for in lines.
#[test]
fn a_scripted_wheel_turns_one_notch_per_line() {
    let events = |params: Value| {
        let (mut a, ctx) = (app(), egui::Context::default());
        let (req, _reply) = ControlRequest::new("ui.scroll", params);
        assert!(handle(&mut a, &ctx, &req).is_none(), "the reply waits for delivery");
        let wheel = |e: &egui::Event| if let egui::Event::MouseWheel { delta, .. } = e { Some(delta.y) } else { None };
        a.synthetic.iter().filter_map(wheel).collect::<Vec<_>>()
    };
    let one = events(json!({"x": 10.0, "y": 10.0, "dy": -1.0, "unit": "line"}));
    assert_eq!(one, events(json!({"x": 10.0, "y": 10.0, "dy": -1.0, "unit": "line", "steps": 1})));
    assert_eq!(events(json!({"x": 10.0, "y": 10.0, "dy": -3.0, "unit": "line"})), one.repeat(3));
}

#[test]
fn shared_base64_retains_control_wire_bytes() {
    assert_eq!(super::base64(b""), "");
    assert_eq!(super::base64(b"f"), "Zg==");
    assert_eq!(super::base64(b"fo"), "Zm8=");
    assert_eq!(super::base64(b"foo"), "Zm9v");
    assert_eq!(super::base64(&[251, 255, 255]), "+///");
    let bytes: Vec<u8> = (0..=255).cycle().take(513).collect();
    for len in 0..=bytes.len() {
        let encoded = super::base64(&bytes[..len]);
        assert_eq!(encoded.len(), len.div_ceil(3) * 4);
        assert!(!encoded.contains(['\r', '\n']));
        assert_eq!(craft_mime::base64::STANDARD.decode(&encoded).unwrap(), bytes[..len]);
    }
}

/// #1942: an exclusive output asked for 128 frames runs at the device's 144-frame minimum period.
/// `audio.health` reports the buffer it runs at as `buffer_frames` (before: the chosen 128, while
/// the stream ran at 144), and the chosen size beside it.
#[test]
fn audio_health_reports_the_buffer_the_output_runs_at() {
    let mut a = app();
    assert!(audio_health(&a, &json!({})).is_err(), "no output: no health");
    let mut player = soundcraft_playback::Player::new(a.engine.session_arc());
    (player.device_buffer, player.device_buffer_running) = (Some(128), Some(144));
    a.player = Some(player);
    let h = audio_health(&a, &json!({})).unwrap();
    assert_eq!((h["buffer_frames"].clone(), h["buffer_chosen"].clone()), (json!(144), json!(128)), "{h}");
    // A stream that reports no running size: the chosen size, as before.
    if let Some(p) = a.player.as_mut() {
        p.device_buffer_running = None;
    }
    assert_eq!(audio_health(&a, &json!({})).unwrap()["buffer_frames"], json!(128));
}

/// #1963 Windows run: with Exclusive saved, the output opened at launch had reopened at 256 for
/// pace, but the status line was empty at 2 s and 5 s: the saved preferences replaced the UI state,
/// status included, after `SoundApp::new` had said it. Setting the preferences says it again, and
/// it stays through the first frames.
#[test]
fn the_pace_status_shows_at_launch_and_stays() {
    let engine = soundcraft_engine::demo::demo_engine();
    let mut player = soundcraft_playback::Player::new(std::sync::Arc::new(engine.session().clone()));
    player.device_name = "喇叭 (RME Fireface UFX)".into();
    (player.device_buffer, player.device_buffer_running) = (Some(64), Some(256));
    player.exclusive_pace =
        Some(soundcraft_playback::PaceNote { slow_frames: 144, event_interval_hns: 53_333, ratio: 0.5625, running: 256, keeps_up: true });
    let mut a = SoundApp::new(engine, Some(player), Services::default());
    // What the desktop app does at launch: the saved preferences replace the UI state.
    a.set_preferences(crate::UiState::default());
    let said = "“喇叭 (RME Fireface UFX)” plays only every 5.3 ms in Exclusive mode, so 144 samples could not keep up; it now runs at 256 samples.";
    assert!(a.ui.status.starts_with(said), "{:?}", a.ui.status);
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    assert!(a.ui.status.starts_with(said), "after the first frames: {:?}", a.ui.status);
}

/// The message about the output opened at launch is in the saved language, though it is said
/// before the first frame (outside `logic` and `ui` text is English).
#[test]
fn the_output_message_at_launch_is_in_the_saved_language() {
    let engine = soundcraft_engine::demo::demo_engine();
    let mut player = soundcraft_playback::Player::new(std::sync::Arc::new(engine.session().clone()));
    player.open_error = Some("the device refused".into());
    let mut a = SoundApp::new(engine, Some(player), Services::default());
    a.set_preferences(crate::UiState { language: crate::localization::Language::PortugueseBrazil, ..crate::UiState::default() });
    assert_eq!(a.ui.status, "Sem saída de áudio: the device refused");
    assert_eq!(crate::localization::current_language(), crate::localization::Language::English, "the language is left as it was");
}

/// #1963: an exclusive output that did not keep up at 144 samples (the driver signalled every
/// 5.33 ms) and was reopened at 256 says so in `audio.health`; one that kept up says null.
#[test]
fn audio_health_reports_an_exclusive_output_reopened_for_pace() {
    let mut a = app();
    let mut player = soundcraft_playback::Player::new(a.engine.session_arc());
    (player.device_buffer, player.device_buffer_running) = (Some(64), Some(256));
    a.player = Some(player);
    assert_eq!(audio_health(&a, &json!({})).unwrap()["exclusive_pace"], json!(null));
    if let Some(p) = a.player.as_mut() {
        p.exclusive_pace =
            Some(soundcraft_playback::PaceNote { slow_frames: 144, event_interval_hns: 53_333, ratio: 0.5625, running: 256, keeps_up: true });
    }
    let h = audio_health(&a, &json!({})).unwrap();
    assert_eq!(h["exclusive_pace"], json!({"slow_frames": 144, "event_interval_ms": 5.3, "ratio": 0.563, "running": 256, "keeps_up": true}), "{h}");
    assert_eq!(h["buffer_frames"], json!(256));
}

/// #1963 review: an input that refused to open (or was lost) leaves `input` null, as before any
/// input opened; `input_error` tells the two apart with the reason.
#[test]
fn audio_health_reports_why_the_input_did_not_open() {
    let mut a = app();
    a.player = Some(soundcraft_playback::Player::new(a.engine.session_arc()));
    let h = audio_health(&a, &json!({})).unwrap();
    assert_eq!((h["input"].clone(), h["input_error"].clone()), (json!(null), json!(null)), "never opened: {h}");
    a.input_error = Some("the device is in use by another app".into());
    let h = audio_health(&a, &json!({})).unwrap();
    assert_eq!((h["input"].clone(), h["input_error"].clone()), (json!(null), json!("the device is in use by another app")), "{h}");
}

/// `ui.menu.invoke` refuses a command whose feature isn't implemented, as Search and the menus
/// leave it out, and changes nothing.
#[test]
fn menu_invoke_refuses_the_object_command() {
    let mut app = app();
    let ctx = egui::Context::default();
    let flags = |app: &SoundApp| {
        let s = app.engine.session();
        s.tracks.iter().map(|t| s.edit.flag(&format!("object.{}", t.id.0))).collect::<Vec<_>>()
    };
    let before = flags(&app);
    let (req, _reply) = ControlRequest::new("ui.menu.invoke", json!({"id": "track.object"}));
    let v = handle(&mut app, &ctx, &req).expect("answered at once");
    assert_eq!(v["ok"], false, "{v}");
    assert!(v["error"].as_str().is_some_and(|e| e.contains("isn't available yet")), "{v}");
    assert_eq!(flags(&app), before, "no track's object flag changed");
}

/// The Object view leaf has no command of its own, so a request that names only its menu path, or
/// gives an empty `id` beside it, still gets the reason it is not available.
#[test]
fn menu_invoke_gives_the_reason_for_the_object_leaf_without_a_command() {
    let mut app = app();
    let ctx = egui::Context::default();
    let path = "View > Mix Window Views > Object";
    for params in [json!({"path": path}), json!({"path": path, "id": ""})] {
        let (req, _reply) = ControlRequest::new("ui.menu.invoke", params.clone());
        let v = handle(&mut app, &ctx, &req).expect("answered at once");
        assert_eq!(v["ok"], false, "{params}: {v}");
        assert!(v["error"].as_str().is_some_and(|e| e.contains("object routing isn't implemented")), "{params}: {v}");
    }
}

/// Disk Allocation has no window, so `ui.menu.invoke` refuses it whether the caller names its
/// command or its menu path, instead of answering that it was invoked.
#[test]
fn menu_invoke_refuses_disk_allocation_by_id_or_path() {
    let mut app = app();
    let ctx = egui::Context::default();
    let params = [
        json!({"id": "setup.disk_allocation"}),
        json!({"path": "Setup > Disk Allocation..."}),
        json!({"path": "Setup > Disk Allocation...", "id": ""}),
    ];
    for params in params {
        let (req, _reply) = ControlRequest::new("ui.menu.invoke", params.clone());
        let v = handle(&mut app, &ctx, &req).expect("answered at once");
        assert_eq!(v["ok"], false, "{params}: {v}");
        assert!(v["error"].as_str().is_some_and(|e| e.contains("no window")), "{params}: {v}");
    }
}

/// `ui.menu.invoke` of a command that waits for the take being recorded fails with the engine's reason instead of
/// answering as if it was dispatched; after Stop the same call opens the dialog.
#[test]
fn menu_invoke_reports_a_command_that_waits_for_the_take() {
    let mut app = app();
    let ctx = egui::Context::default();
    let invoke = |app: &mut SoundApp, id: &str| {
        let (req, _reply) = ControlRequest::new("ui.menu.invoke", json!({"id": id}));
        handle(app, &ctx, &req).expect("answered at once")
    };
    let tracks = app.engine.session().tracks.len();
    app.engine.transport.recording = true;
    for id in ["ui.new_tracks_dialog", "track.new", "session.new"] {
        let v = invoke(&mut app, id);
        assert_eq!(v["ok"], false, "{id}: {v}");
        assert!(v["error"].as_str().is_some_and(|e| e.contains("stop recording first")), "{id}: {v}");
        assert!(app.dialogs.open.is_none(), "{id}: no dialog opened");
        assert!(app.engine.transport.recording, "{id}: the take goes on");
    }
    assert_eq!(app.engine.session().tracks.len(), tracks);
    app.engine.transport.recording = false;
    let v = invoke(&mut app, "ui.new_tracks_dialog");
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["result"]["dialog"], "new_tracks", "{v}");
}

/// The disabled Object view leaf is refused even when the caller names the command it sits under,
/// while that command's other leaves still run.
#[test]
fn menu_invoke_refuses_the_object_view_leaf_given_its_id() {
    let mut app = app();
    let ctx = egui::Context::default();
    let invoke = |app: &mut SoundApp, leaf: &str| {
        let params = json!({"id": "view.mix_section", "path": format!("View > Mix Window Views > {leaf}")});
        let (req, _reply) = ControlRequest::new("ui.menu.invoke", params);
        handle(app, &ctx, &req).expect("answered at once")
    };
    let v = invoke(&mut app, "Object");
    assert_eq!(v["ok"], false, "{v}");
    assert!(v["error"].as_str().is_some_and(|e| e.contains("isn't available yet")), "{v}");
    let v = invoke(&mut app, "Comments");
    assert_eq!(v["ok"], true, "a supported leaf still runs: {v}");
}

/// `ui.menu.invoke` refuses the Solo Mode leaf for Momentary, which the engine refuses too, instead
/// of answering that it invoked it. AFL and PFL with no AFL/PFL path open the prompt that offers I/O
/// Setup and say so; SIP, Latch and X-OR run, and AFL and PFL once a path is chosen.
#[test]
fn menu_invoke_refuses_the_unavailable_solo_modes() {
    let mut app = app();
    let ctx = egui::Context::default();
    let invoke = |app: &mut SoundApp, leaf: &str| {
        let params = json!({"id": "options.solo_mode", "path": format!("Options > Solo Mode > {leaf}")});
        let (req, _reply) = ControlRequest::new("ui.menu.invoke", params);
        handle(app, &ctx, &req).expect("answered at once")
    };
    let v = invoke(&mut app, "Momentary");
    assert_eq!(v["ok"], false, "{v}");
    assert!(v["error"].as_str().is_some_and(|e| e.contains("isn't available yet")), "{v}");
    for leaf in ["AFL (After Fader Listen)", "PFL (Pre Fader Listen)"] {
        let v = invoke(&mut app, leaf);
        assert_eq!(v["ok"], true, "{leaf}: {v}");
        assert_eq!(v["result"]["dialog"], "afl_pfl_path_prompt", "{leaf}: offers to open I/O Setup: {v}");
        assert_eq!(app.engine.session().edit.solo_mode, "sip", "{leaf}: the mode stays");
        app.dialogs.open = None;
    }
    for leaf in ["X-OR (Cancels Previous Solo)", "Latch", "SIP (Solo In Place)"] {
        let v = invoke(&mut app, leaf);
        assert_eq!(v["ok"], true, "{leaf}: {v}");
    }
    app.engine.execute("setup.afl_pfl_path", &json!({"path": app.engine.session().outputs[0].name.clone()})).unwrap();
    for leaf in ["AFL (After Fader Listen)", "PFL (Pre Fader Listen)"] {
        let v = invoke(&mut app, leaf);
        assert_eq!(v["ok"], true, "{leaf}: {v}");
    }
}

/// A request on the person's own channel may write anywhere on this computer, but a path on
/// another computer is refused from its text before anything opens it: an export command's and a
/// screenshot's alike. `127.0.0.1` is this computer, so the test reaches no other host.
/// Whether `error` is the roots' refusal of a network path from its text, rather than an error from looking the
/// share up (which would have contacted that computer).
#[cfg(windows)]
fn refused_as_a_network_path(error: &str) -> bool {
    error.starts_with("automation path rejected: UNC paths are refused")
}

#[cfg(windows)]
#[test]
fn the_control_channel_refuses_paths_on_another_computer() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    warm(&mut a, &ctx);
    let remote = r"\\127.0.0.1\no-such-share";
    let params = json!({"command": "file.export_session_text", "params": {"path": format!(r"{remote}\info.txt")}});
    let (req, reply) = ControlRequest::new("engine.execute", params);
    run_request(&mut a, &ctx, &req);
    let v = reply.try_recv().expect("the export replies at once");
    assert!(v["error"].as_str().is_some_and(refused_as_a_network_path), "{v}");

    let reply = request(&mut a, Some(&PathBuf::from(format!(r"{remote}\shot.png"))));
    let out = frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192));
    let callback = take_callback(&out).expect("the screenshot is admitted");
    callback.complete(Arc::new(ColorImage::filled([800, 600], Color32::BLUE)));
    let _ = ctx.run_logic(&raw_input(800.0, 600.0, 8192), |ctx| a.logic(ctx));
    let v = reply.try_recv().expect("one screenshot reply");
    assert!(v["error"].as_str().is_some_and(refused_as_a_network_path), "{v}");
}

/// A scripted Cmd/Ctrl+C or X in a text field acts on the field, but what it copies never reaches the OS clipboard
/// (#1473): the copy from a host key press does.
#[test]
fn a_scripted_selection_in_a_text_field_is_not_published_for_primary() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.advance_test_clock(Duration::ZERO);
    warm(&mut a, &ctx);
    let keys = a.engine.session().track_by_name("Keys").unwrap().id;
    a.dialogs.open_rename_track(keys, "Keys");
    warm(&mut a, &ctx);
    let settled =
        |out: &egui::FullOutput| out.platform_output.commands.iter().filter(|c| matches!(c, egui::OutputCommand::TextSelectionSettled(_))).count();
    let command = if ctx.os() == egui::os::OperatingSystem::Mac {
        egui::Modifiers { mac_cmd: true, command: true, ..egui::Modifiers::NONE }
    } else {
        egui::Modifiers { ctrl: true, command: true, ..egui::Modifiers::NONE }
    };
    // A user's End then Ctrl+A reselects the name, and the finished frame reports it.
    let mut host = 0;
    for (key, modifiers) in [(egui::Key::End, egui::Modifiers::NONE), (egui::Key::A, command)] {
        let mut raw = raw_input(800.0, 600.0, 8192);
        for pressed in [true, false] {
            raw.events.push(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
        }
        host += settled(&frame(&mut a, &ctx, raw));
    }
    assert!(host > 0, "a user's selection is reported");
    // The same keys through `ui.key` reselect it too, but no frame reports it.
    let mut scripted = 0;
    for params in [json!({"key": "End"}), json!({"key": "A", "cmd": true})] {
        let (req, reply) = ControlRequest::new("ui.key", params);
        assert!(handle(&mut a, &ctx, &req).is_none());
        for _ in 0..64 {
            if !gesture_pending(&a) {
                break;
            }
            scripted += settled(&frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192)));
        }
        assert_eq!(reply.try_recv().unwrap()["ok"], true);
    }
    for _ in 0..4 {
        scripted += settled(&frame(&mut a, &ctx, raw_input(800.0, 600.0, 8192)));
    }
    assert_eq!(scripted, 0, "a scripted selection was published for PRIMARY");
}

#[test]
fn a_scripted_clipboard_chord_puts_nothing_on_the_system_clipboard() {
    let (mut a, ctx) = (app(), egui::Context::default());
    crate::framework::install_headless(&ctx);
    a.advance_test_clock(Duration::ZERO);
    warm(&mut a, &ctx);
    let keys = a.engine.session().track_by_name("Keys").unwrap().id;
    // The Rename Track field opens focused with the old name selected.
    a.dialogs.open_rename_track(keys, "Keys");
    warm(&mut a, &ctx);
    let copies = |out: &egui::FullOutput| {
        out.platform_output.commands.iter().filter(|c| matches!(c, egui::OutputCommand::CopyText(_) | egui::OutputCommand::CopyImage(_))).count()
    };
    let modifiers = if ctx.os() == egui::os::OperatingSystem::Mac {
        egui::Modifiers { mac_cmd: true, command: true, ..egui::Modifiers::NONE }
    } else {
        egui::Modifiers { ctrl: true, command: true, ..egui::Modifiers::NONE }
    };
    let mut raw = raw_input(800.0, 600.0, 8192);
    for pressed in [true, false] {
        raw.events.push(egui::Event::Key { key: egui::Key::C, physical_key: None, pressed, repeat: false, modifiers });
    }
    assert_eq!(copies(&frame(&mut a, &ctx, raw)), 1, "a host Ctrl+C in the field copies its text");
    let scripted = |a: &mut SoundApp, key: &str| {
        let (req, reply) = ControlRequest::new("ui.key", json!({"key": key, "cmd": true}));
        assert!(handle(a, &ctx, &req).is_none());
        let mut published = 0;
        for _ in 0..64 {
            if !gesture_pending(a) {
                break;
            }
            published += copies(&frame(a, &ctx, raw_input(800.0, 600.0, 8192)));
        }
        assert_eq!(reply.try_recv().unwrap()["ok"], true);
        assert_eq!(published, 0, "scripted {key} published a copy");
    };
    for key in ["c", "x"] {
        scripted(&mut a, key);
    }
    // A scripted chord stays a key in the field: it is no clipboard event, so the cut did nothing.
    assert!(matches!(&a.dialogs.open, Some(crate::dialogs::Dialog::RenameTrack { name, .. }) if name == "Keys"));
    // With nothing focused the chord runs Edit › Copy on the clips, and still writes no system clipboard.
    a.dialogs.open = None;
    warm(&mut a, &ctx);
    scripted(&mut a, "c");
}

#[test]
fn menu_invoke_reports_preferences_refused_while_bounce_is_open() {
    let mut app = app();
    let ctx = egui::Context::default();
    let invoke = |app: &mut SoundApp| {
        let (req, _reply) = ControlRequest::new("ui.menu.invoke", json!({"id": "setup.preferences"}));
        handle(app, &ctx, &req).expect("answered at once")
    };
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    let direct = app.run("setup.preferences", json!({"value": true})).unwrap_err();
    let result = invoke(&mut app);
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["error"], direct);
    assert!(!app.ui.show_preferences);
    app.dialogs.open = None;
    assert_eq!(invoke(&mut app)["ok"], true);
    assert!(app.ui.show_preferences);
}

/// `ui.system_usage` replies with the memory and disk figures Window › System Usage shows.
#[test]
fn system_usage_replies_with_the_memory_and_disk_figures() {
    let (mut a, ctx) = (app(), egui::Context::default());
    let (req, _reply) = ControlRequest::new("ui.system_usage", json!({}));
    let v = handle(&mut a, &ctx, &req).expect("system usage replies immediately");
    assert_eq!(v["ok"], true, "{v}");
    for key in ["process_bytes", "audio_bytes", "disk_cache_bytes", "streamed_files", "late_samples", "failed_reads"] {
        assert!(v["result"].get(key).is_some(), "{key} in {v}");
    }
    assert!(v["result"]["audio_bytes"].as_u64().is_some_and(|b| b > 0), "the demo's decoded audio counts: {v}");
}

/// Two tracks with a short clip each, and the request to bounce their stems into `dir`.
fn stems_request(dir: &Path) -> (SoundApp, ControlRequest, Receiver<Value>) {
    let mut a = app();
    a.engine = soundcraft_engine::Engine::default();
    let s = a.engine.session_mut();
    for (name, level) in [("Kick", 0.5_f32), ("Lead", 0.25)] {
        let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some(name));
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4_800]] };
        let source = soundcraft_engine::io::add_source(s, name, audio, None, soundcraft_model::FileFormat::Wav);
        let clip = soundcraft_model::Clip::audio(s.new_clip_id(), name, source, 0, 0, 4_800);
        soundcraft_engine::edit::place_clip(s, track, clip);
    }
    let params = json!({"command": soundcraft_engine::io::BOUNCE_STEMS_ID, "params": {"dir": dir, "start": 0, "end": 4_800}});
    let (req, reply) = ControlRequest::new("engine.execute", params);
    (a, req, reply)
}

/// Steps the stems bounce until `done`, checking that nothing was answered before.
fn step_stems(a: &mut SoundApp, ctx: &egui::Context, reply: &Receiver<Value>, done: impl Fn(&SoundApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done(a) {
        assert!(Instant::now() < deadline, "{}", a.ui.status);
        assert!(reply.try_recv().is_err(), "answered before the last stem");
        crate::bounce::step(a, ctx);
    }
}

/// #3701: the stems are rendered over several frames, and the request is answered, as it is for a caller that waits
/// inside one frame, when the last file is there. A request sent after it waits for it.
#[test]
fn a_stems_bounce_runs_over_frames_and_answers_after_the_last_file() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, req, reply) = stems_request(dir.path());
    let ctx = egui::Context::default();
    let (later, later_reply) = ControlRequest::new("engine.commands", json!({}));
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(req).unwrap();
    tx.send(later).unwrap();
    a.control_rx = Some(rx);
    drain(&mut a, &ctx);
    let first = a.bounce.as_ref().unwrap().path().to_path_buf();
    step_stems(&mut a, &ctx, &reply, |a| a.bounce.as_ref().is_none_or(|job| job.path() != first));
    assert!(first.exists() && a.bounce.is_some(), "the second stem follows the first");
    assert!(crate::bounce::progress(&a) >= 0.5);
    drain(&mut a, &ctx);
    assert!(later_reply.try_recv().is_err(), "a later request ran before the stems were written");
    step_stems(&mut a, &ctx, &reply, |a| a.bounce.is_none());
    let answer = reply.try_recv().expect("one reply");
    let files = answer["result"]["files"].as_array().unwrap();
    assert!(files.len() == 2 && files.iter().all(|f| Path::new(f.as_str().unwrap()).exists()), "{answer}");
    let params = json!({"dir": dir.path(), "start": 0, "end": 4_800});
    assert_eq!(a.run(soundcraft_engine::io::BOUNCE_STEMS_ID, params).unwrap(), answer["result"]);
    drain(&mut a, &ctx);
    assert_eq!(later_reply.try_recv().unwrap()["ok"], true);
}

/// The answer and the status line name both the audio and the plugins that the stems were rendered without.
#[test]
fn a_stems_bounce_over_frames_names_everything_it_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, req, reply) = stems_request(dir.path());
    let ctx = egui::Context::default();
    let s = a.engine.session_mut();
    let (kick, lead) = (s.tracks[0].clips()[0].source().unwrap(), s.tracks[1].id);
    s.pool.remove(kick);
    let source = s.track(lead).unwrap().clips()[0].source().unwrap();
    let huge = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![f32::MAX; 4_800]] };
    s.pool.insert(source, Arc::new(soundcraft_model::SourceAudio::new(huge)));
    a.engine.execute("mix.insert", &json!({"track": lead.0, "slot": 0, "plugin": "gain", "params": {"gain": 24.0}})).unwrap();
    run_request(&mut a, &ctx, &req);
    step_stems(&mut a, &ctx, &reply, |a| a.bounce.is_none());
    let answer = reply.try_recv().expect("one reply");
    let result = &answer["result"];
    assert_eq!(result["missing_audio"], json!([{"audio": "Kick", "track": "Kick"}]), "{answer}");
    assert_eq!(result["failed_plugins"][0]["track"], "Lead", "{answer}");
    let status = &a.ui.status;
    assert!(status.contains("The audio file of Kick on Kick is missing") && status.contains("Gain on Lead"), "{status}");
}

/// Without a track there is nothing to write: the request is refused, not answered with no files, and leaves no folder.
#[test]
fn a_stems_bounce_of_an_empty_session_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let stems = dir.path().join("Stems");
    let mut a = app();
    a.engine = soundcraft_engine::Engine::default();
    let params = json!({"command": soundcraft_engine::io::BOUNCE_STEMS_ID, "params": {"dir": stems}});
    let (req, reply) = ControlRequest::new("engine.execute", params);
    run_request(&mut a, &egui::Context::default(), &req);
    assert_eq!(reply.try_recv().expect("one reply")["ok"], false);
    assert!(a.bounce.is_none() && a.stems.is_none() && !stems.exists());
}

/// Stopping a stems bounce answers its request, keeps the stems already written, and forgets a close it held back.
#[test]
fn a_stopped_stems_bounce_answers_and_keeps_its_finished_files() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, req, reply) = stems_request(dir.path());
    let ctx = egui::Context::default();
    run_request(&mut a, &ctx, &req);
    let first = a.bounce.as_ref().unwrap().path().to_path_buf();
    step_stems(&mut a, &ctx, &reply, crate::bounce::publishing);
    assert!(crate::bounce::defer_close(&mut a));
    step_stems(&mut a, &ctx, &reply, |a| a.bounce.as_ref().is_none_or(|job| job.path() != first));
    let second = a.bounce.as_ref().unwrap().path().to_path_buf();
    a.quit_requested = true;
    crate::bounce::step(&mut a, &ctx);
    assert_eq!(reply.try_recv().expect("one reply")["ok"], false);
    assert!(a.bounce.is_none() && a.stems.is_none() && !a.bounce_close_pending);
    assert!(first.exists() && !second.exists());
}

/// Closing the window during a stems bounce waits for all of its files: whoever asked for them over the control channel
/// would otherwise get some, and no answer.
#[test]
fn a_close_during_a_stems_bounce_waits_for_its_last_file() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, req, reply) = stems_request(dir.path());
    let ctx = egui::Context::default();
    run_request(&mut a, &ctx, &req);
    assert!(!crate::bounce::publishing(&a), "the first stem still renders");
    assert!(crate::bounce::defer_close(&mut a));
    let mut closed = false;
    let deadline = Instant::now() + Duration::from_secs(30);
    while a.stems.is_some() {
        assert!(Instant::now() < deadline && !closed, "{}", a.ui.status);
        let out = ctx.run_logic(&RawInput::default(), |ctx| crate::bounce::step(&mut a, ctx));
        closed |= out.viewport_commands.get(&ViewportId::ROOT).is_some_and(|v| v.contains(&ViewportCommand::Close));
    }
    assert!(closed, "the close is asked for again after the last file");
    let answer = reply.try_recv().expect("one reply");
    assert_eq!(answer["result"]["files"].as_array().map(Vec::len), Some(2), "{answer}");
}

/// Every stem of an agent's request stays inside its folders, not only the one started while the request ran.
#[cfg(unix)]
#[test]
fn the_later_stems_of_an_agent_stay_in_its_folders() {
    let (inside, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let theirs = outside.path().join("theirs.wav");
    std::fs::write(&theirs, b"theirs").unwrap();
    let (mut a, mut req, reply) = stems_request(inside.path());
    let ctx = egui::Context::default();
    let roots = AutomationRoots::new(&[], &[inside.path()]).unwrap().unwrap();
    req.agent = Some(Arc::new(AgentScope { roots, folders: json!({}) }));
    run_request(&mut a, &ctx, &req);
    let first = a.bounce.as_ref().unwrap().path().to_path_buf();
    let second = first.with_file_name(first.file_name().unwrap().to_string_lossy().replace("Kick", "Lead"));
    assert_ne!(first, second);
    std::os::unix::fs::symlink(&theirs, &second).unwrap();
    step_stems(&mut a, &ctx, &reply, |a| a.bounce.is_none());
    assert_eq!(reply.try_recv().expect("one reply")["ok"], false);
    assert_eq!(std::fs::read(&theirs).unwrap(), b"theirs");
}
