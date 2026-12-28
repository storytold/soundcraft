//! The IR Reverb's plugin window: Load Impulse Response… picks an audio file and the
//! reverb plays it, the window names what is loaded, and Clear takes it away, each one undo step.
//! An audio file dropped on the window loads the same way. Previous and Next go through a folder of
//! responses that is chosen once.

use craft_audio::{AudioBuffer, BitDepth, EncodeOptions};
use egui::{DroppedFile, Event, Key, Modifiers, vec2};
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

/// The demo app with the IR Reverb in the Kick's first insert slot and its window open.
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

#[test]
fn the_picture_dims_what_length_leaves_out() {
    let mut ins = soundcraft_model::Insert::new("ir_reverb");
    assert!((soundcraft_ui_egui::panels::impulse_window::heard_share(&ins) - 1.0).abs() < 1e-6, "all of it by default");
    ins.params.insert("length".into(), 25.0);
    assert!((soundcraft_ui_egui::panels::impulse_window::heard_share(&ins) - 0.25).abs() < 1e-6);
}

/// With a file dialog that answers later (a sheet on macOS): a cancelled one loads nothing, an answer that comes after
/// the window closed is for no window, also when the window is open again by then, and one for the open window loads.
#[test]
fn a_dialog_that_answers_later_loads_into_the_window_that_asked_only() {
    let dir = std::env::temp_dir().join(format!("sc-impulse-window-late-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("stone hall.wav");
    response(&path);
    let (mut h, kick) = harness(Some(path.clone()));
    // Each dialog shown leaves the sender of its answer here.
    let shown = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let dialogs = std::rc::Rc::clone(&shown);
    h.state_mut().services.start_pick = Some(Box::new(move |_| {
        let (tx, rx) = std::sync::mpsc::channel();
        dialogs.borrow_mut().push(tx);
        Some(rx)
    }));
    let ask = |h: &mut Harness<'_, SoundApp>| {
        h.get_by_label("Load Impulse Response…").click();
        h.run_steps(3);
        shown.borrow_mut().pop().expect("the dialog is shown")
    };

    ask(&mut h).send(Vec::new()).unwrap();
    h.run_steps(3);
    assert_eq!(loaded(&h, kick), None, "a cancelled dialog");

    let late = ask(&mut h);
    h.get_by_label("Load Impulse Response…").focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::NONE, Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Load Impulse Response…").is_none(), "Escape closes the window");
    h.state_mut().ui.plugin_windows.push((kick, 0));
    h.run_steps(3);
    late.send(vec![path.clone()]).unwrap();
    h.run_steps(3);
    assert_eq!(loaded(&h, kick), None, "an answer for the window that closed");

    ask(&mut h).send(vec![path]).unwrap();
    h.run_steps(3);
    assert_eq!(loaded(&h, kick).as_deref(), Some("stone hall"));

    h.state_mut().services.pick_folder = Some(Box::new(|_| None));
    h.run_steps(3);
    h.get_by_label("Response Folder…").click();
    h.run_steps(3);
    let late_folder = shown.borrow_mut().pop().expect("the folder opens through the sheet service");
    h.get_by_label("Response Folder…").focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::NONE, Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Response Folder…").is_none());
    h.state_mut().ui.plugin_windows.push((kick, 0));
    h.run_steps(3);
    late_folder.send(vec![dir.clone()]).unwrap();
    h.run_steps(3);
    assert!(h.state().ui.impulse_folder.is_empty(), "the previous window's folder must be discarded");
    h.get_by_label("Response Folder…").click();
    h.run_steps(3);
    shown.borrow_mut().pop().unwrap().send(vec![dir.clone()]).unwrap();
    h.run_steps(3);
    assert_eq!(Path::new(&h.state().ui.impulse_folder), dir);
    assert_eq!(loaded(&h, kick).as_deref(), Some("stone hall"));
    let _ = std::fs::remove_dir_all(dir);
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
