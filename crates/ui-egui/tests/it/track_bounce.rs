#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[test]
fn track_menu_opens_the_file_dialog_and_cancel_does_not_edit_or_create_files() {
    use egui::vec2;
    use egui_kittest::{Harness, kittest::Queryable};
    use soundcraft_ui_egui::{Services, SoundApp, dialogs::Dialog};
    use std::sync::Arc;

    let mut engine = soundcraft_engine::demo::demo_engine();
    let track = engine.session().tracks[0].id;
    engine.session_mut().edit.selected_tracks = vec![track];
    let mut app = SoundApp::new(engine, None, Services::default());
    let snapshot = app.engine.session_arc();
    let dest = std::env::temp_dir().join(format!("soundcraft-track-bounce-cancel-{}.wav", std::process::id()));
    soundcraft_ui_egui::menus::invoke_menu(&mut app, "track.bounce", "Track > Bounce...");
    let Some(Dialog::TrackBounce(form)) = &mut app.dialogs.open else { panic!("missing Track Bounce dialog") };
    form.destination = dest.to_string_lossy().into();

    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    assert!(h.state().dialogs.open.is_none());
    assert!(!dest.exists());
    assert!(Arc::ptr_eq(&snapshot, &h.state().engine.session_arc()));
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[test]
fn track_dialog_delivers_only_the_selected_source_through_the_native_worker() {
    use craft_audio::{AudioBuffer, decode};
    use egui::vec2;
    use egui_kittest::{Harness, kittest::Queryable};
    use soundcraft_engine::{Engine, io};
    use soundcraft_model::{ChannelFormat, Clip, FileFormat, TrackId, TrackKind};
    use soundcraft_time::Range;
    use soundcraft_ui_egui::{Services, SoundApp, dialogs::Dialog};
    use std::{
        sync::Arc,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    fn pulse_track(engine: &mut Engine, name: &str, frame: usize, level: f32) -> TrackId {
        let s = engine.session_mut();
        let mut samples = vec![0.0; 256];
        samples[frame] = level;
        let sample_rate = s.sample_rate.hz();
        let source = io::add_source(s, name, AudioBuffer { sample_rate, channels: vec![samples] }, None, FileFormat::Wav);
        let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
        let clip = Clip::audio(s.new_clip_id(), name, source, 0, 0, 256);
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
        track
    }

    let mut engine = Engine::default();
    let chosen = pulse_track(&mut engine, "Selected", 60, 0.25);
    pulse_track(&mut engine, "Not selected", 100, 0.75);
    let sample_rate = engine.session().sample_rate.hz();
    let edit = &mut engine.session_mut().edit;
    edit.selected_tracks = vec![chosen];
    edit.link_timeline_edit = true;
    edit.selection = Range { start: 32, end: 160 };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("soundcraft-track-bounce-ui-{}-{now}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let output = dir.join("Selected.wav");

    let mut app = SoundApp::new(engine, None, Services::default());
    let snapshot = app.engine.session_arc();
    let revision = app.engine.revision;
    let undo = app.engine.undo_label().map(str::to_owned);
    soundcraft_ui_egui::menus::invoke_menu(&mut app, "track.bounce", "Track > Bounce...");
    let Some(Dialog::TrackBounce(form)) = &mut app.dialogs.open else { panic!("missing Track Bounce dialog") };
    form.destination = output.to_string_lossy().into();
    form.bits = "32f";
    form.pan = false;
    form.volume = false;
    form.dither = false;

    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h.get_by_label("Bounce").click();
    let started = Instant::now();
    while !h.state().ui.status.starts_with("Bounced ") && started.elapsed() < Duration::from_secs(5) {
        h.step();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(h.state().ui.status, "Bounced 1 track(s)");
    let (_, decoded) = decode(&std::fs::read(output).unwrap(), None).unwrap();
    let mut expected = vec![0.0; 128];
    expected[60 - 32] = 0.25;
    assert_eq!(decoded.sample_rate, sample_rate);
    assert_eq!(decoded.channels, [expected]);
    assert!(h.state().dialogs.open.is_none());
    assert!(Arc::ptr_eq(&snapshot, &h.state().engine.session_arc()));
    assert_eq!(h.state().engine.revision, revision);
    assert_eq!(h.state().engine.undo_label(), undo.as_deref());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[test]
fn track_dialog_refreshes_its_manifest_and_retains_inputs_after_rejection() {
    use egui::{Key, vec2};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use serde_json::json;
    use soundcraft_ui_egui::{Services, SoundApp, dialogs::Dialog, menus::invoke_menu};

    macro_rules! request {
        ($app:expr) => {
            match &mut $app.dialogs.open {
                Some(Dialog::TrackBounce(request)) => request,
                _ => panic!("missing Track Bounce dialog"),
            }
        };
    }

    let mut engine = soundcraft_engine::demo::demo_engine();
    let track = engine.session().tracks[0].id;
    engine.session_mut().edit.link_timeline_edit = true;
    let select = |engine: &mut soundcraft_engine::Engine, start: i64, end: i64| {
        engine.execute("edit.select", &json!({"tracks": [track.0], "start": start, "end": end, "exact": true})).unwrap();
    };
    select(&mut engine, 32, 160);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("soundcraft-track-bounce-preview-{}-{now}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let initial = dir.join("initial.wav").to_string_lossy().into_owned();
    let invalid = dir.join("invalid.mp3").to_string_lossy().into_owned();
    let output = dir.join("corrected.wav").to_string_lossy().into_owned();

    let mut app = SoundApp::new(engine, None, Services::default());
    invoke_menu(&mut app, "track.bounce", "Track > Bounce...");
    request!(app).destination = initial.clone();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h.get_by_label(&initial);
    h.get_by_label("Render range: 32 to 160 samples");
    assert!(!h.get_by_label("Bounce").accesskit_node().is_disabled());
    assert!(!std::path::Path::new(&initial).exists());

    let form = request!(h.state_mut());
    form.destination = invalid.clone();
    form.pan = false;
    form.bits = "32f";
    h.run_steps(4);
    assert!(h.query_by_label_contains("file extension must match").is_some());
    assert!(h.get_by_label("Bounce").accesskit_node().is_disabled());
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert_eq!(request!(h.state_mut()).destination, invalid);
    assert!(!std::path::Path::new(&invalid).exists());
    assert!(h.query_by_label(&initial).is_none());
    assert!(h.query_by_label("Render range: 32 to 160 samples").is_none());

    request!(h.state_mut()).destination = output.clone();
    h.run_steps(4);
    h.get_by_label(&output);
    h.get_by_label("Render range: 32 to 160 samples");
    select(&mut h.state_mut().engine, 48, 192);
    h.run_steps(4);
    h.get_by_label(&output);
    h.get_by_label("Render range: 48 to 192 samples");
    assert!(h.query_by_label("Render range: 32 to 160 samples").is_none());

    // The destination can become invalid between a successful preview and job start.
    std::fs::write(&output, b"existing export").unwrap();
    h.get_by_label("Bounce").click();
    h.run_steps(4);
    assert!(h.state().ui.status.contains("already exists"));
    assert!(h.get_by_label("Bounce").accesskit_node().is_disabled());
    let form = request!(h.state_mut());
    assert_eq!(form.destination, output);
    assert_eq!(form.bits, "32f");
    assert!(!form.pan);
    assert_eq!(std::fs::read(&output).unwrap(), b"existing export");

    std::fs::remove_file(&output).unwrap();
    h.get_by_label("Refresh Preview").click();
    h.run_steps(4);
    h.get_by_label(&output);
    h.get_by_label("Render range: 48 to 192 samples");
    assert!(!std::path::Path::new(&output).exists());
    std::fs::remove_dir(dir).unwrap();
}
