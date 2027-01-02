//! The Sampler's instrument window: audio dropped on it loads the sample (by path on the
//! desktop, by bytes in the browser), and built-in instruments show their parameters.

use craft_audio::{AudioBuffer, BitDepth, EncodeOptions};
use egui::accesskit::Role;
use egui::{DroppedFile, Event, Modifiers, PointerButton, Rect, Shape, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Insert, TrackId, TrackKind};
use soundcraft_playback::Player;
use soundcraft_ui_egui::sampler_window::SampleRead;
use soundcraft_ui_egui::{Services, SoundApp};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug)]
struct Dropped {
    path: PathBuf,
    bytes: Vec<u8>,
}

impl DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.path
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        Ok(self.bytes.clone())
    }
}

fn wav(secs: f32) -> Vec<u8> {
    let n = (48_000.0 * secs) as usize;
    let one: Vec<f32> = (0..n).map(|i| 0.4 * (std::f32::consts::TAU * 220.0 * i as f32 / 48_000.0).sin()).collect();
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![one; 2] };
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
    craft_audio::encode(&buf, &opts).unwrap()
}

/// Feed one harness frame through the raw-input hook before stepping, so dropped files and scripted input are
/// handled.
fn step(h: &mut Harness<'_, SoundApp>) {
    let mut raw = std::mem::take(h.input_mut());
    let ctx = h.ctx.clone();
    h.state_mut().raw_input_hook(&ctx, &mut raw);
    *h.input_mut() = raw;
    h.step();
}

/// A demo app with the Keys sampler window open and six settled frames, plus that track's id.
fn harness() -> (Harness<'static, SoundApp>, TrackId) {
    let engine = soundcraft_engine::demo::demo_engine();
    let keys = engine.session().tracks.iter().find(|t| t.name == "Keys").unwrap().id;
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.plugin_windows.push((keys, soundcraft_mix::INSTRUMENT_SLOT));
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    for _ in 0..6 {
        step(&mut h);
    }
    (h, keys)
}

fn instrument(h: &Harness<'_, SoundApp>, t: TrackId) -> soundcraft_model::Insert {
    h.state().engine.session().track(t).unwrap().instrument.clone().unwrap()
}

/// Drops `file` with the pointer at the centre of the Keys sampler window.
fn drop_on_window(h: &mut Harness<'_, SoundApp>, keys: TrackId, file: Dropped) {
    let r = h.state().sample_drop_targets.iter().rev().find(|(_, t)| *t == keys).map(|(r, _)| *r).expect("the sampler window is a drop target");
    h.state_mut().synthetic.push(Event::PointerMoved(r.center()));
    for _ in 0..3 {
        step(h);
    }
    h.input_mut().dropped_files.push(Arc::new(file));
    step(h);
    for _ in 0..3 {
        step(h);
    }
}

#[test]
fn built_in_instruments_show_their_parameters() {
    let (h, keys) = harness();
    assert_eq!(instrument(&h, keys).plugin, "subtractive_synth");
    // The slider, not the value field beside it, which has the same name.
    let _ = h.get_by_role_and_label(Role::Slider, "Cutoff");
}

#[test]
fn dropping_audio_with_a_path_loads_the_sampler() {
    let dir = std::env::temp_dir().join(format!("sc-sampler-window-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pluck.wav");
    std::fs::write(&path, wav(0.5)).unwrap();
    let (mut h, keys) = harness();
    drop_on_window(&mut h, keys, Dropped { path: path.clone(), bytes: Vec::new() });
    let ins = instrument(&h, keys);
    assert_eq!(ins.plugin, "sampler");
    let src = h.state().engine.session().source(ins.sample.unwrap()).cloned().unwrap();
    assert_eq!(src.name, "pluck");
    assert_eq!(src.frames, 24_000);
    assert!(h.state().engine.session().pool.get(src.id).is_some());
    assert!(h.state().ui.status.contains("loaded into the sampler"), "{}", h.state().ui.status);
    // The window now shows the sample strip and the sampler's own parameters.
    let _ = h.get_by_label("Load Sample…");
    let _ = h.get_by_role_and_label(Role::Slider, "Root Note");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dropping_audio_without_a_path_reads_its_bytes() {
    let (mut h, keys) = harness();
    drop_on_window(&mut h, keys, Dropped { path: PathBuf::from("web drop.wav"), bytes: wav(0.25) });
    // Nothing loads until the shell has read the bytes (asynchronously, in the browser).
    assert_eq!(instrument(&h, keys).plugin, "subtractive_synth");
    let reads = h.state_mut().take_sample_reads();
    assert_eq!(reads.len(), 1);
    assert_eq!(reads[0].track, keys);
    for r in &reads {
        let bytes = r.file.bytes();
        h.state_mut().load_sample_bytes(r, bytes);
    }
    let ins = instrument(&h, keys);
    assert_eq!(ins.plugin, "sampler");
    assert_eq!(h.state().engine.session().source(ins.sample.unwrap()).map(|s| s.name.as_str()), Some("web drop"));
    assert_eq!(h.state().engine.undo_label(), Some("Load Sampler Sample"));
    // Unreadable bytes leave the track alone and say why.
    let before = h.state().engine.session().sources.len();
    h.state_mut().load_sample_bytes(&reads[0], Err("permission denied".into()));
    assert!(h.state().ui.status.contains("permission denied"));
    assert_eq!(h.state().engine.session().sources.len(), before);
}

/// A sample whose bytes the shell reads replaces a hosted instrument as one with a path does: Undo brings the
/// instrument back with the settings it played with, not those the session last stored.
#[test]
fn undo_of_a_sample_dropped_without_a_path_brings_the_instrument_back_as_it_was() {
    crate::track_preset_state::install_clap_fixture();
    let mut engine = Engine::default();
    let track = engine.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    engine.session_mut().track_mut(track).unwrap().instrument = Some(Insert::new("clap:org.soundcraft.test.gain"));
    let player = Player::new(engine.session_arc());
    let live = player.capture_states().remove(0).2;
    let stale: Vec<u8> = [0.25_f64, 0.0].into_iter().flat_map(f64::to_le_bytes).collect();
    assert_ne!(live, stale);
    engine.session_mut().track_mut(track).unwrap().instrument.as_mut().unwrap().set_state_bytes(&stale);
    let mut app = SoundApp::new(engine, Some(player), Services::default());
    let file = Arc::new(Dropped { path: PathBuf::from("web drop.wav"), bytes: wav(0.25) });
    app.load_sample_bytes(&SampleRead { track, file: file.clone() }, file.bytes());
    let instrument = |app: &SoundApp| app.engine.session().track(track).unwrap().instrument.clone().unwrap();
    assert_eq!(instrument(&app).plugin, "sampler");
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(instrument(&app).plugin, "clap:org.soundcraft.test.gain");
    assert_eq!(instrument(&app).state_bytes(), Some(live));
}

/// With Loop on, the loop's start "L" is drawn over the sample's start "S" as long as both are at the beginning, and
/// over a part of it when "S" is a little further on: a press right behind the line of "S" is one on the flag "L". The
/// drag is a quick one: it counts as a drag only when the pointer is well past the flag. A second button pressed
/// below the flags, right of the line of "S", before the drag counts does not move where it was pressed.
#[test]
fn a_drag_moves_the_flag_that_shows_where_it_was_pressed() {
    for (sample_start, chord) in [(0.0, false), (1.0, false), (1.0, true)] {
        let (mut h, keys) = harness();
        drop_on_window(&mut h, keys, Dropped { path: PathBuf::from("web drop.wav"), bytes: wav(0.25) });
        for r in h.state_mut().take_sample_reads() {
            h.state_mut().load_sample_bytes(&r, r.file.bytes());
        }
        for (param, value) in [("loop_mode", 1.0), ("start", sample_start)] {
            h.state_mut().run("mix.instrument_param", json!({"track": keys.0, "param": param, "value": value})).unwrap();
        }
        for _ in 0..3 {
            step(&mut h);
        }
        let flags = |h: &Harness<'_, SoundApp>, tag: &str| -> Vec<Rect> {
            let texts = h.output().shapes.iter().filter_map(|s| if let Shape::Text(t) = &s.shape { Some(t) } else { None });
            texts.filter(|t| t.galley.job.text == tag).map(|t| t.visual_bounding_rect()).collect()
        };
        let (start, looped) = (flags(&h, "S"), flags(&h, "L"));
        let near = |l: &&Rect| start.iter().any(|s| s.center().distance(l.center()) < 9.0);
        let flag = looped.iter().find(near).expect("L over S").center();
        let start = start.iter().find(|s| s.center().distance(flag) < 9.0).unwrap().center();
        // A flag stands to the right of its line, and is 12 points wide.
        // Low on the flag for the chord, so that the second press below it is too close to count as a drag.
        let at = start + vec2(if chord { -2.0 } else { -5.0 }, if chord { 4.0 } else { 0.0 });
        assert!((at.x - flag.x).abs() < 6.0, "on the flag L: {at:?}, {flag:?}");
        let press = |button, pos, pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
        let button = |pos, pressed| press(PointerButton::Primary, pos, pressed);
        let mut events = vec![Event::PointerMoved(at), button(at, true)];
        if chord {
            let second = start + vec2(2.0, 8.0);
            events.extend([Event::PointerMoved(second), press(PointerButton::Secondary, second, true)]);
        }
        events.extend((1..=5).map(|i| Event::PointerMoved(at + vec2(20.0 * i as f32, 0.0))));
        events.push(button(at + vec2(100.0, 0.0), false));
        for event in events {
            h.input_mut().events.push(event);
            step(&mut h);
        }
        let params = instrument(&h, keys).params;
        assert!(params.get("loop_start").is_some_and(|v| *v > 1.5), "{params:?}");
        assert!(params.get("start").is_none_or(|v| *v == sample_start), "{params:?}");
    }
}

/// A non-audio drop goes to the shell exactly once and does not change the instrument or queue a sample read.
#[test]
fn non_audio_drops_are_left_to_the_shell() {
    let (mut h, keys) = harness();
    drop_on_window(&mut h, keys, Dropped { path: PathBuf::from("/tmp/song.scraft"), bytes: Vec::new() });
    assert_eq!(instrument(&h, keys).plugin, "subtractive_synth");
    assert!(h.state_mut().take_sample_reads().is_empty());
    let host = h.state_mut().take_dropped_files();
    assert_eq!(host.len(), 1, "a session drop is handed to the shell once");
    assert!(host.first().is_some_and(|f| f.path().ends_with("song.scraft")));
    assert!(h.state_mut().take_dropped_files().is_empty(), "later steps do not replay it");
}

#[test]
fn a_built_in_instruments_menu_opens_its_parameters() {
    let engine = soundcraft_engine::demo::demo_engine();
    let keys = engine.session().tracks.iter().find(|t| t.name == "Keys").unwrap().id;
    let app = SoundApp::new(engine, None, Services::default());
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(400.0, 400.0))
        .build_ui_state(move |ui, app: &mut SoundApp| soundcraft_ui_egui::mix_window::instrument_menu(app, ui, keys), app);
    h.step();
    assert!(h.state().ui.plugin_windows.is_empty());
    h.get_by_label("Edit Parameters…").click();
    h.step();
    assert_eq!(h.state().ui.plugin_windows, vec![(keys, soundcraft_mix::INSTRUMENT_SLOT)]);
}

/// What a drop did is published in the pass that handled it, before another message can take its place.
#[test]
fn a_dropped_file_is_announced_in_the_same_pass() {
    let path = std::env::temp_dir().join(format!("sc-sampler-announced-{}.wav", std::process::id()));
    std::fs::write(&path, wav(0.1)).unwrap();
    let (mut h, keys) = harness();
    let r = h.state().sample_drop_targets.iter().rev().find(|(_, t)| *t == keys).map(|(r, _)| *r).unwrap();
    h.state_mut().synthetic.push(Event::PointerMoved(r.center()));
    for _ in 0..3 {
        step(&mut h);
    }
    let said = h.state().ui.announcements;
    h.input_mut().dropped_files.push(Arc::new(Dropped { path: path.clone(), bytes: Vec::new() }));
    for _ in 0..4 {
        step(&mut h);
        if h.state().ui.announcements > said {
            break;
        }
    }
    let status = h.state().ui.status.clone();
    assert!(status.contains("loaded into the sampler"), "{status}");
    assert!(h.query_by_role_and_label(Role::Status, &status).is_some(), "{status}");
    std::fs::remove_file(&path).unwrap();
}

/// Space plays from a focused Load Sample… button without opening the file chooser.
#[test]
fn space_with_load_focused_plays_without_opening_the_file_chooser() {
    let engine = soundcraft_engine::demo::demo_engine();
    let keys = engine.session().tracks.iter().find(|t| t.name == "Keys").unwrap().id;
    let services = Services { pick_open: Some(Box::new(|_, _| panic!("Space opened the file chooser"))), ..Services::default() };
    let mut app = SoundApp::new(engine, None, services);
    app.run("mix.instrument", json!({"track": keys.0, "plugin": "sampler"})).unwrap();
    app.ui.plugin_windows.push((keys, soundcraft_mix::INSTRUMENT_SLOT));
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    for _ in 0..6 {
        step(&mut h);
    }
    h.get_by_label("Load Sample…").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    assert!(h.state().is_playing());
}

/// Space plays from a focused Clear button without clearing the loaded sample.
#[test]
fn space_with_clear_focused_plays_without_clearing_the_sample() {
    let (mut h, keys) = harness();
    drop_on_window(&mut h, keys, Dropped { path: PathBuf::from("web drop.wav"), bytes: wav(0.25) });
    for r in h.state_mut().take_sample_reads() {
        h.state_mut().load_sample_bytes(&r, r.file.bytes());
    }
    for _ in 0..4 {
        step(&mut h);
    }
    let before = instrument(&h, keys).sample;
    assert!(before.is_some());
    h.get_by_role_and_label(Role::Button, "Clear").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    assert!(h.state().is_playing());
    assert_eq!(instrument(&h, keys).sample, before, "Space must not clear the loaded sample");
}
