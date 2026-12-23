//! Bounce Mix renders across frames behind a progress window instead of freezing the app.
use egui::vec2;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp};
use std::path::{Path, PathBuf};

fn harness() -> Harness<'static, SoundApp> {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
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
    assert_eq!(file.frames() as i64, frames);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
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
    h.run();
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
    let _ = std::fs::remove_dir_all(&dir);
}
