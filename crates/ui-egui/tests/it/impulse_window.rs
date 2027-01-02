//! The Convolution Reverb's plugin window: Load Impulse Response… picks an audio file and the
//! reverb plays it, the window names what is loaded, and Clear takes it away, each one undo step.
//! An audio file dropped on the window loads the same way. Previous and Next go through a folder of
//! responses that is chosen once.

use craft_audio::{AudioBuffer, BitDepth, EncodeOptions};
use egui::{DroppedFile, Event, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A generated response (a click and one quieter echo, no recorded sound) as a stereo WAV.
fn response(path: &Path) {
    let mut one = vec![0.0_f32; 24_000];
    one[0] = 0.8;
    one[4_800] = 0.4;
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![one; 2] };
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int24);
    std::fs::write(path, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
}

/// The demo app with the Convolution Reverb in the Kick's first insert slot and its window open.
/// The file chooser answers `picked`, or is absent.
fn harness(picked: Option<PathBuf>) -> (Harness<'static, SoundApp>, TrackId) {
    let pick_open: Option<Box<dyn Fn(&str, &[&str]) -> Option<PathBuf>>> = picked.map(|p| {
        let pick: Box<dyn Fn(&str, &[&str]) -> Option<PathBuf>> = Box::new(move |purpose, _| (purpose == "mix.impulse_load").then(|| p.clone()));
        pick
    });
    harness_with(Services { pick_open, ..Services::default() })
}

fn harness_with(services: Services) -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services);
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.run("mix.insert", json!({"track": kick.0, "slot": 0, "plugin": "ir_reverb"})).unwrap();
    app.ui.plugin_windows.push((kick, 0));
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    (h, kick)
}

fn loaded(h: &Harness<'_, SoundApp>, t: TrackId) -> Option<String> {
    let s = h.state().engine.session();
    let ins = s.track(t).unwrap().mixer.inserts[0].clone().unwrap();
    assert_eq!(ins.plugin, "ir_reverb");
    ins.sample.and_then(|id| s.source(id)).map(|src| src.name.clone())
}

#[test]
fn space_with_load_focused_plays_without_opening_the_file_chooser() {
    let services = Services { pick_open: Some(Box::new(|_, _| panic!("Space opened the file chooser"))), ..Services::default() };
    let (mut h, _) = harness_with(services);
    h.get_by_label("Load Impulse Response…").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    assert!(h.state().is_playing());
}

#[test]
fn the_window_loads_a_picked_response_names_it_and_clears_it() {
    let dir = std::env::temp_dir().join(format!("sc-impulse-window-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("stone hall.wav");
    response(&path);
    let (mut h, kick) = harness(Some(path));
    let _ = h.get_by_label("No impulse response: the track passes unchanged");
    assert!(h.query_by_label("Clear Impulse Response").is_none(), "nothing to clear yet");

    h.get_by_label("Load Impulse Response…").click();
    h.run_steps(3);
    assert_eq!(loaded(&h, kick).as_deref(), Some("stone hall"));
    assert_eq!(h.state().engine.undo_label(), Some("Load Impulse Response"));
    let _ = h.get_by_label("stone hall · 0.50 s · stereo · 48.0 kHz");
    // The reverb's own controls are below it.
    assert!(h.query_all_by_label("Pre-Delay").next().is_some());

    // Space is playback even on a focused Clear. A click still clears the response.
    h.get_by_label("Clear Impulse Response").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    assert!(h.state().is_playing());
    assert_eq!(loaded(&h, kick).as_deref(), Some("stone hall"));
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    assert!(!h.state().is_playing());

    h.get_by_label("Clear Impulse Response").click();
    h.run_steps(3);
    assert_eq!(loaded(&h, kick), None);
    assert_eq!(h.state().engine.undo_label(), Some("Clear Impulse Response"));
    let _ = h.get_by_label("No impulse response: the track passes unchanged");
    // Undo brings the response back, as it does for any edit.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(loaded(&h, kick).as_deref(), Some("stone hall"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_file_that_is_no_audio_is_refused_and_the_status_line_says_so() {
    let dir = std::env::temp_dir().join(format!("sc-impulse-window-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("notes.wav");
    std::fs::write(&path, b"not audio at all").unwrap();
    let (mut h, kick) = harness(Some(path));
    let sources = h.state().engine.session().sources.len();
    h.get_by_label("Load Impulse Response…").click();
    h.run_steps(3);
    assert_eq!(loaded(&h, kick), None);
    assert_eq!(h.state().engine.session().sources.len(), sources);
    assert!(h.state().ui.status.contains("notes.wav"), "{}", h.state().ui.status);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn without_a_file_chooser_the_button_is_off() {
    let (h, _) = harness(None);
    assert!(h.get_by_label("Load Impulse Response…").accesskit_node().is_disabled());
}

#[derive(Debug)]
struct Dropped(PathBuf);

impl DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        Err("read from its path".into())
    }
}

/// One frame through the raw-input hook, so a dropped file and scripted input are handled.
fn step(h: &mut Harness<'_, SoundApp>) {
    let mut raw = std::mem::take(h.input_mut());
    let ctx = h.ctx.clone();
    h.state_mut().raw_input_hook(&ctx, &mut raw);
    *h.input_mut() = raw;
    h.step();
}

#[test]
fn an_audio_file_dropped_on_the_window_becomes_the_response() {
    let dir = std::env::temp_dir().join(format!("sc-impulse-window-drop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("stairwell.wav");
    response(&path);
    let (mut h, kick) = harness(None);
    let r =
        h.state().impulse_drop_targets.iter().find(|(_, t, slot)| *t == kick && *slot == 0).map(|(r, ..)| *r).expect("the window is a drop target");
    h.state_mut().synthetic.push(Event::PointerMoved(r.center()));
    for _ in 0..3 {
        step(&mut h);
    }
    h.input_mut().dropped_files.push(Arc::new(Dropped(path)));
    for _ in 0..4 {
        step(&mut h);
    }
    assert_eq!(loaded(&h, kick).as_deref(), Some("stairwell"));
    assert_eq!(h.state().engine.undo_label(), Some("Load Impulse Response"));
    assert!(h.state_mut().take_dropped_files().is_empty(), "the file was not also left for the shell to import");
    let _ = std::fs::remove_dir_all(dir);
}

/// One mono file of a true-stereo set: a click half a second long at 48 kHz.
fn part(path: &Path, sample_rate: u32) {
    let mut one = vec![0.0_f32; 24_000];
    one[480] = 0.8;
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int24);
    std::fs::write(path, craft_audio::encode(&AudioBuffer { sample_rate, channels: vec![one] }, &opts).unwrap()).unwrap();
}

/// Drops `files` together on the open window.
fn drop_together(h: &mut Harness<'_, SoundApp>, files: &[PathBuf]) {
    let (r, ..) = h.state().impulse_drop_targets[0];
    h.state_mut().synthetic.push(Event::PointerMoved(r.center()));
    for _ in 0..3 {
        step(h);
    }
    for file in files {
        h.input_mut().dropped_files.push(Arc::new(Dropped(file.clone())));
    }
    for _ in 0..4 {
        step(h);
    }
}

#[test]
fn a_true_stereo_set_dropped_together_becomes_one_response() {
    let dir = std::env::temp_dir().join(format!("sc-impulse-window-set-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let files = ["R.R", "R.L", "L.R", "L.L"].map(|end| dir.join(format!("hall.{end}.wav")));
    files.iter().for_each(|f| part(f, 48_000));
    let (mut h, kick) = harness(None);
    let sources = h.state().engine.session().sources.len();
    drop_together(&mut h, &files);
    assert_eq!(loaded(&h, kick).as_deref(), Some("hall"));
    assert_eq!(h.state().engine.session().sources.len(), sources + 1);
    assert!(h.state_mut().take_dropped_files().is_empty(), "the other three were not left for the shell to import");
    // The Kick is mono, so the window says that it doesn't get all of the room; a stereo track does.
    let _ = h.get_by_label("hall · 0.50 s · true stereo, which only a stereo track plays in full · 48.0 kHz");
    let app = h.state();
    let s = app.engine.session();
    let reverb = s.track(kick).unwrap().mixer.inserts[0].clone().unwrap();
    let pad = s.track_by_name("Pad").unwrap().id;
    let line = soundcraft_ui_egui::panels::impulse_window::response_line(app, pad, &reverb);
    assert_eq!(line, "hall · 0.50 s · true stereo (LL, LR, RL, RR) · 48.0 kHz");
    // No file of the set is still waited for: the next import is heard at once.
    let other = dir.join("speech.wav");
    part(&other, 48_000);
    soundcraft_ui_egui::import::start(h.state_mut(), json!({"path": other}));
    for _ in 0..2000 {
        step(&mut h);
        if h.state().ui.status == "Imported speech.wav" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(h.state().ui.announcement, "Imported speech.wav");
    let _ = std::fs::remove_dir_all(dir);
}

/// The files of a refused set are no more clips than those of one that loads. What else was dropped
/// with it, another set too, is left to the shell as ever.
#[test]
fn a_refused_true_stereo_set_is_not_left_to_the_import_and_other_files_are() {
    let dir = std::env::temp_dir().join(format!("sc-impulse-window-refused-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = |name: &str| dir.join(format!("{name}.wav"));
    let mut files = ["hall.L.L", "cave.L.L", "hall.L.R", "speech", "cave.L.R", "hall.R.R"].map(file).to_vec();
    files.iter().for_each(|f| part(f, 48_000));
    let (mut h, kick) = harness(None);
    let others = ["cave.L.L", "speech", "cave.L.R"].map(file);
    // One of the four is missing, then it is there at another sample rate.
    for why in ["lacks hall.R.L.wav", "96000 Hz"] {
        drop_together(&mut h, &files);
        assert_eq!(loaded(&h, kick), None);
        assert!(h.state().ui.status.contains(why), "{}", h.state().ui.status);
        let left: Vec<PathBuf> = h.state_mut().take_dropped_files().iter().map(|f| f.path().to_path_buf()).collect();
        assert_eq!(left, others, "{why}");
        part(&file("hall.R.L"), 96_000);
        files.push(file("hall.R.L"));
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_picture_dims_what_length_leaves_out() {
    let mut ins = soundcraft_model::Insert::new("ir_reverb");
    assert!((soundcraft_ui_egui::panels::impulse_window::heard_share(&ins) - 1.0).abs() < 1e-6, "all of it by default");
    ins.params.insert("length".into(), 25.0);
    assert!((soundcraft_ui_egui::panels::impulse_window::heard_share(&ins) - 0.25).abs() < 1e-6);
}

#[test]
fn next_and_previous_load_the_neighbour() {
    let dir = std::env::temp_dir().join(format!("sc-impulse-window-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("Halls")).unwrap();
    for file in ["cellar.wav", "Halls/large.wav", "Halls/small.wav"] {
        response(&dir.join(file));
    }
    let picked = dir.clone();
    let (mut h, kick) = harness_with(Services { pick_folder: Some(Box::new(move |_| Some(picked.clone()))), ..Services::default() });
    let press = |h: &mut Harness<'_, SoundApp>, button: &str| {
        let had = loaded(h, kick);
        h.get_by_label(button).click();
        for _ in 0..3 {
            h.step();
            // The line is read out as it changes, so it must be right in every frame.
            let none = h.query_by_label("No impulse response: the track passes unchanged").is_some();
            assert!(!none || had.is_none(), "{button} after {had:?}");
        }
        loaded(h, kick)
    };
    assert!(h.get_by_label("Next Response").accesskit_node().is_disabled(), "no folder to go through yet");
    assert_eq!(press(&mut h, "Response Folder…"), None, "choosing the folder loads nothing");
    assert_eq!(press(&mut h, "Next Response").as_deref(), Some("cellar"));
    assert_eq!(press(&mut h, "Next Response").as_deref(), Some("Halls/large"));
    let _ = h.get_by_label("Halls/large · 0.50 s · stereo · 48.0 kHz · 2 of 3");
    assert_eq!(press(&mut h, "Next Response").as_deref(), Some("Halls/small"));
    assert_eq!(press(&mut h, "Next Response").as_deref(), Some("Halls/small"));
    assert_eq!(h.state().ui.status, "This is the last impulse response in the folder");
    assert_eq!(press(&mut h, "Previous Response").as_deref(), Some("Halls/large"));
    // Going through the folder was one undo step.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(loaded(&h, kick), None);
    // The folder is this computer's, not part of a window layout.
    let layout = serde_json::to_value(soundcraft_ui_egui::UiState::default()).unwrap();
    let folder = h.state().ui.impulse_folder.clone();
    soundcraft_ui_egui::panels::windows::recall_configuration(h.state_mut(), &layout).unwrap();
    assert_eq!((h.state().ui.impulse_folder.as_str(), Path::new(&folder)), (folder.as_str(), dir.as_path()));
    let _ = std::fs::remove_dir_all(dir);
}

/// A response of two seconds of noise that dies away, for a graph to show.
fn ringing(path: &Path) {
    let mut seed = 1_u32;
    let one: Vec<f32> = (0..96_000)
        .map(|i| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed as f32 / u32::MAX as f32 - 0.5) * (-6.9 * i as f32 / 48_000.0).exp()
        })
        .collect();
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![one] };
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int24);
    std::fs::write(path, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
}

fn decay(h: &Harness<'_, SoundApp>, t: TrackId) -> f32 {
    h.state().engine.session().track(t).unwrap().mixer.inserts[0].as_ref().unwrap().params.get("mf_decay").copied().unwrap_or(100.0)
}

#[test]
fn advanced_shows_the_graph_whose_circles_set_how_long_a_band_rings() {
    const CIRCLE: &str = "MF, Mid Decay";
    let dir = std::env::temp_dir().join(format!("sc-impulse-window-advanced-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("noise.wav");
    ringing(&path);
    let (mut h, kick) = harness(Some(path));
    h.get_by_label("Load Impulse Response…").click();
    h.run_steps(3);
    assert!(h.query_by_label(CIRCLE).is_none(), "the picture comes first");
    h.get_by_label("Advanced").click();
    h.run_steps(3);
    let at = h.get_by_label(CIRCLE).rect().center();
    let button = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    h.event(Event::PointerMoved(at));
    h.event(button(at, true));
    h.run_steps(2);
    for i in 1..=6 {
        h.event(Event::PointerMoved(at - vec2(20.0 * i as f32, 0.0)));
        h.run_steps(1);
    }
    let left = at - vec2(120.0, 0.0);
    h.event(button(left, false));
    h.run_steps(3);
    let dragged = decay(&h, kick);
    assert!(dragged < 95.0, "{dragged}");
    let now = h.get_by_label(CIRCLE).rect().center();
    assert!((now.x - left.x).abs() < 6.0, "the circle is where the pointer left it: {now:?}, not {left:?}");
    // The whole drag is one undo step.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!((decay(&h, kick) - 100.0).abs() < 1e-3);
    h.run_steps(2);
    h.get_by_label(CIRCLE).focus();
    h.run_steps(2);
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(2);
    assert!(decay(&h, kick) > 100.0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_image_with_the_responses_name_is_its_picture() {
    let dir = std::env::temp_dir().join(format!("sc-impulse-window-picture-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["hall", "stairs"] {
        ringing(&dir.join(format!("{name}.wav")));
    }
    image::RgbImage::from_pixel(8, 4, image::Rgb([200, 90, 30])).save(dir.join("hall.png")).unwrap();
    let (mut h, kick) = harness(None);
    for (name, own) in [("hall", true), ("stairs", false)] {
        h.state_mut().run("mix.impulse_load", json!({"track": kick.0, "slot": 0, "path": dir.join(format!("{name}.wav"))})).unwrap();
        let picture = format!("Picture of the impulse response: {name}");
        // It is read in the background.
        for _ in 0..200 {
            h.run_steps(1);
            if h.query_by_label(&picture).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(h.query_by_label(&picture).is_some(), own, "{name}");
        assert_eq!(h.query_by_label(&format!("Sound of the impulse response, pitch over time: {name}")).is_some(), !own, "{name}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn impulse_response_line_can_be_selected_and_copied_while_keeping_live_region() {
    let (mut h, _) = harness(None);
    let expected = "No impulse response: the track passes unchanged";
    let line = h.get_by_label(expected);
    assert_eq!(line.accesskit_node().live(), egui::accesskit::Live::Polite, "response line keeps its polite live region");
    let rect = line.rect();
    let start = egui::pos2(rect.left() + 2.0, rect.center().y);
    let end = egui::pos2((start.x + 80.0).min(rect.right() - 2.0), rect.center().y);
    h.event(Event::PointerMoved(start));
    h.event(Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    h.event(Event::PointerMoved(end));
    h.step();
    h.event(Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.step();
    h.event(Event::Copy);
    h.step();
    let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(text) => Some(text.as_str()),
        _ => None,
    });
    assert!(copied.is_some_and(|t| !t.is_empty() && expected.contains(t)), "impulse response line should copy selected text, got {copied:?}");
}
