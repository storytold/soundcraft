use craft_audio::{AudioBuffer, BitDepth, EncodeFormat, EncodeOptions};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_engine::{Engine, io};
use soundcraft_model::SourceId;
use soundcraft_ui_egui::{Services, SoundApp};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!("soundcraft-relink-ui-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn audio(&self, name: &str, level: f32) -> PathBuf {
        let path = self.0.join(name);
        let bytes = craft_audio::encode(
            &AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 64]] },
            &EncodeOptions::new(EncodeFormat::Wav).with_bit_depth(BitDepth::Float32),
        )
        .unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn app(path: &std::path::Path) -> (SoundApp, SourceId) {
    let mut engine = Engine::default();
    let bytes = std::fs::read(path).unwrap();
    let result = io::import_audio_bytes(&mut engine, "Lost take.wav", &bytes, None, None, 0).unwrap();
    let id = SourceId(result["source"].as_u64().unwrap());
    let mut session = engine.session().clone();
    session.pool.remove(id);
    engine.replace_session(session);
    let selected = path.to_path_buf();
    let services = Services {
        pick_open: Some(Box::new(move |purpose, _| {
            assert_eq!(purpose, "media.relink");
            Some(selected.clone())
        })),
        ..Services::default()
    };
    (SoundApp::new(engine, None, services), id)
}

fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    harness_sized(app, vec2(1600.0, 1000.0))
}

fn harness_sized(app: SoundApp, size: egui::Vec2) -> Harness<'static, SoundApp> {
    Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(size).build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    )
}

fn steps(h: &mut Harness<'_, SoundApp>) {
    for _ in 0..4 {
        h.step();
    }
}

fn enter(h: &mut Harness<'_, SoundApp>) {
    h.input_mut().events.push(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    steps(h);
    h.input_mut().events.push(Event::Key { key: Key::Enter, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.step();
}

#[test]
fn audio_health_opens_relink_and_browse_restores_media_without_stale_report() {
    let f = Fixture::new();
    let path = f.audio("original.wav", 0.25);
    let (mut app, id) = app(&path);
    app.ui.show_audio_health = true;
    let mut h = harness(app);
    steps(&mut h);
    h.get_by_label("Relink Audio…").click();
    steps(&mut h);
    assert_eq!(h.state().dialogs.open_name(), Some("relink_audio"));
    h.get_by_label("Browse…").click();
    steps(&mut h);
    enter(&mut h);
    steps(&mut h);
    assert!(!h.state().engine.session().pool.contains(id));
    h.get_by_label("I have checked that this is the original audio").click();
    steps(&mut h);
    h.get_by_label("Relink Audio").click();
    steps(&mut h);
    assert!(h.state().dialogs.open.is_none());
    assert_eq!(h.state().ui.status, "Audio relinked");
    assert!(h.state().engine.session().pool.contains(id));
    assert_eq!(h.state().audio_health_report.as_ref().unwrap().as_ref().unwrap()["issue_count"], 0);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    steps(&mut h);
    assert!(!h.state().engine.session().pool.contains(id));
    assert_eq!(h.state().audio_health_report.as_ref().unwrap().as_ref().unwrap()["issue_count"], 1);
    let _ = h.get_by_label("Relink Audio…");
    h.state_mut().run("edit.redo", json!({})).unwrap();
    steps(&mut h);
    assert!(h.state().engine.session().pool.contains(id));
    assert_eq!(h.state().audio_health_report.as_ref().unwrap().as_ref().unwrap()["issue_count"], 0);
}

#[test]
fn recovery_clears_the_previous_choice_and_consent_even_when_source_ids_match() {
    use soundcraft_engine::autosave::Autosaver;
    let f = Fixture::new();
    let (mut first, id) = app(&f.audio("first.wav", 0.25));
    let (mut second, reused) = app(&f.audio("second.wav", 0.5));
    assert_eq!(id, reused);
    second.engine.session_mut().name = "Recovered take".into();
    second.engine.session_mut().sources[0].path = "missing.wav".into();
    let root = f.0.join("Recovery");
    let writer = Autosaver::new(root.clone());
    writer.write(second.engine.session_arc(), None, None);
    writer.flush().unwrap();
    drop(writer);
    let left = crate::unsaved_work::leftover(&root);

    first.ui.show_audio_health = true;
    let mut h = harness(first);
    steps(&mut h);
    h.get_by_label("Relink Audio…").click();
    steps(&mut h);
    h.get_by_label("Browse…").click();
    steps(&mut h);
    h.get_by_label("I have checked that this is the original audio").click();
    steps(&mut h);
    let current = h.state_mut();
    // A refused recovery leaves the current document and its dialog intact.
    current.engine.transport.recording = true;
    current.recover(&left);
    assert_eq!(current.dialogs.open_name(), Some("relink_audio"));
    assert!(current.audio_health_report.is_some());
    current.engine.transport.recording = false;
    crate::unsaved_work::recover_in(current, &root);
    assert_eq!(current.engine.session().name, "Recovered take");
    assert_eq!(current.engine.session().sources[0].id, id);
    assert!(current.dialogs.open.is_none());
    assert!(current.audio_health_report.is_none());
    enter(&mut h);
    assert!(!h.state().engine.session().pool.contains(id));
}

#[test]
fn non_unicode_path_in_relink_is_announced_in_an_inline_notice() {
    #[cfg(unix)]
    let name: std::ffi::OsString = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"Take\xff.wav").to_os_string();
    #[cfg(windows)]
    let name: std::ffi::OsString = std::os::windows::ffi::OsStringExt::from_wide(&[0x54, 0xD800, 0x2E, 0x77]);
    #[cfg(not(any(unix, windows)))]
    return;
    let f = Fixture::new();
    let path = f.audio("original.wav", 0.25);
    let (mut app, _) = app(&path);
    let bad = f.0.join(name);
    app.services.pick_open = Some(Box::new(move |_, _| Some(bad.clone())));
    app.ui.show_audio_health = true;
    let mut h = harness(app);
    steps(&mut h);
    h.get_by_label("Relink Audio…").click();
    steps(&mut h);
    h.get_by_label("Browse…").click();
    steps(&mut h);
    let notice = h.get_by_role_and_label(egui::accesskit::Role::Alert, "The selected path is not valid Unicode.");
    assert_eq!(egui_kittest::kittest::NodeT::accesskit_node(&notice).live(), egui::accesskit::Live::Polite);
}

#[test]
fn audio_health_copies_the_clip_problem_and_path_as_one_selection() {
    let mut app = SoundApp::new(Engine::default(), None, Services::default());
    app.ui.show_audio_health = true;
    app.audio_health_report = Some(Ok(json!({
        "audio_clips": 1, "issue_count": 1,
        "issues": [{
            "track": "Track 2", "playlist": "Main", "clip": "Bass", "active": true,
            "message": "Offline audio source", "path": "/Media/Bass.wav"
        }]
    })));
    let mut h = harness(app);
    steps(&mut h);
    let line = "Track 2 / Main / Bass";
    let clip = h.get_by_role_and_label(egui::accesskit::Role::Label, line).rect();
    let path = h.get_by_role_and_label(egui::accesskit::Role::Label, "/Media/Bass.wav").rect();
    let drag = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let start = egui::pos2(clip.left() + 0.1, clip.center().y);
    let end = egui::pos2(path.right() - 0.1, path.center().y);
    h.event(Event::PointerMoved(start));
    h.step();
    h.event(drag(start, true));
    h.step();
    h.event(Event::PointerMoved(end));
    h.step();
    h.event(drag(end, false));
    h.step();
    let modifiers = if cfg!(target_os = "macos") { Modifiers::MAC_CMD | Modifiers::COMMAND } else { Modifiers::CTRL | Modifiers::COMMAND };
    h.event(Event::Key { key: Key::C, physical_key: None, pressed: true, repeat: false, modifiers });
    h.step();
    let copied = h.output().platform_output.commands.iter().find_map(|command| match command {
        egui::OutputCommand::CopyText(text) => Some(text.as_str()),
        _ => None,
    });
    assert_eq!(copied, Some("Track 2 / Main / Bass\nOffline audio source\n/Media/Bass.wav"));
}

#[test]
fn audio_health_shows_streaming_metrics_and_refreshes_them() {
    use egui::accesskit::Role;

    let mut app = SoundApp::new(Engine::default(), None, Services::default());
    app.ui.show_audio_health = true;
    app.audio_health_report = Some(Ok(json!({
        "audio_clips": 0, "issue_count": 0, "healthy": true,
        "streaming": {
            "streamed_sources": 3, "underrun_samples": 11, "app_underrun_samples": 27,
            "read_failures": 4, "playback_errors": 2, "cache_bytes": 100,
            "cache_limit_bytes": 200, "overview_bytes": 50
        }
    })));
    let mut h = harness(app);
    for visuals in [egui::Visuals::light(), egui::Visuals::dark()] {
        h.ctx.set_visuals(visuals);
        steps(&mut h);
        for label in [
            "Streamed sources: 3",
            "Current stream underrun samples: 11",
            "Samples missed when stream registry was unavailable (app lifetime): 27",
            "Read failures: 4",
            "Streams with playback errors: 2",
            "Stream cache bytes: 100",
            "Sum of stream cache limits (bytes): 200",
            "Overview bytes: 50",
        ] {
            assert!(h.query_by_role_and_label(Role::Label, label).is_some(), "{label}");
        }
    }
    h.get_by_label("Refresh Report").click();
    steps(&mut h);
    assert!(h.query_by_role_and_label(Role::Label, "Current stream underrun samples: 0").is_some());
    assert_eq!(h.state().audio_health_report.as_ref().unwrap().as_ref().unwrap()["streaming"]["streamed_sources"], 0);
    assert!(h.query_by_label("All audio clips have loaded media within source bounds.").is_some());
}

#[test]
fn audio_health_distinguishes_unavailable_streaming_values_from_zero() {
    let mut app = SoundApp::new(Engine::default(), None, Services::default());
    app.ui.show_audio_health = true;
    app.audio_health_report = Some(Ok(json!({
        "audio_clips": 0, "issue_count": 0, "healthy": true,
        "streaming": {"streamed_sources": 0, "underrun_samples": null, "app_underrun_samples": -1, "read_failures": "bad"}
    })));
    let mut h = harness(app);
    steps(&mut h);
    assert!(h.query_by_label("Streamed sources: 0").is_some());
    for label in [
        "Current stream underrun samples: Unavailable",
        "Samples missed when stream registry was unavailable (app lifetime): Unavailable",
        "Read failures: Unavailable",
        "Streams with playback errors: Unavailable",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label}");
    }
    h.state_mut().audio_health_report = Some(Ok(json!({"audio_clips": 0, "issue_count": 0, "streaming": null})));
    steps(&mut h);
    assert!(h.query_by_label("Disk streaming diagnostics unavailable.").is_some());
}

#[test]
fn audio_health_streaming_report_can_be_scrolled_on_a_small_screen() {
    let mut app = SoundApp::new(Engine::default(), None, Services::default());
    app.ui.show_audio_health = true;
    let mut h = harness_sized(app, vec2(480.0, 320.0));
    steps(&mut h);
    let at = h.get_by_label("Refresh Report").rect().center() + vec2(0.0, 40.0);
    h.event(Event::PointerMoved(at));
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -450.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    h.run_steps(20);
    let node = h.get_by_label("Overview bytes: 0");
    assert!(h.ctx.content_rect().contains(node.rect().center()), "the last streaming value is reachable on a small screen");
}
