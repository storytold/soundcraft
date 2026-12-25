//! Unsaved work outlives a crash or an exit without Quit and is offered at the next launch.
use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable, by},
};
use serde_json::json;
use soundcraft_engine::autosave::leftovers;
use soundcraft_ui_egui::{ControlRequest, Services, SoundApp};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

#[path = "../../clap-host/tests/common/mod.rs"]
mod clap_fixture;

/// One test at a time: a child process another test starts (fontconfig's `fc-match`) holds copies
/// of this process's open files until it execs, so a released autosave lock can still look taken.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("soundcraft-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Autosaves are written in the background.
fn eventually(done: impl Fn() -> bool) -> bool {
    for _ in 0..300 {
        if done() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    done()
}

fn autosaved(root: &Path) -> String {
    let folders = std::fs::read_dir(root).into_iter().flatten().flatten();
    folders.map(|d| std::fs::read_to_string(d.path().join("session.scraft")).unwrap_or_default()).collect()
}

fn launch(root: &Path) -> SoundApp {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.autosave_dir = Some(root.to_path_buf());
    app.leftovers = leftovers(root);
    app
}

#[test]
fn an_exit_without_quit_offers_unsaved_changes_at_the_next_launch() {
    let _one = one_at_a_time();
    let dir = folder("recovery-quit");
    let root = dir.join("Autosave");
    let path = dir.join("Song.scraft");
    let mut first = launch(&root);
    first.run("session.save_as", json!({"path": path})).unwrap();
    // Leftovers are offered only when newer than their session file; on filesystems with coarse
    // timestamps (tmpfs) the save and the autosave right after it can share one mtime (#579).
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(1);
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(then).unwrap();
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    drop(first);

    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            launch(&root),
        );
    h.run_steps(3);
    h.get_by_label("Recover").click();
    h.run_steps(3);
    let e = &h.state().engine;
    assert!(e.session().track_by_name("Vocal").is_some() && e.is_dirty());
    assert_eq!(e.path, Some(path.to_string_lossy().into_owned()));
    assert!(leftovers(&root).is_empty());
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    h.state_mut().run("session.save", json!({})).unwrap();
    assert!(eventually(|| std::fs::read_dir(&root).unwrap().count() == 0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn every_change_is_autosaved_within_a_second() {
    let _one = one_at_a_time();
    let dir = folder("recovery-changes");
    let root = dir.join("Autosave");
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            launch(&root),
        );
    for name in ["Vocal", "Bass"] {
        h.state_mut().run("track.new", json!({"name": name})).unwrap();
        h.run_steps(1);
        assert!(eventually(|| autosaved(&root).contains(name)), "{name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recovering_keeps_the_unsaved_work_it_replaces() {
    let _one = one_at_a_time();
    let dir = folder("recovery-replace");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    let left = leftovers(&root);
    assert_eq!((left.len(), left[0].name.as_str(), left[0].origin.as_deref()), (1, "Untitled", None));
    let mut next = launch(&root);
    next.run("track.new", json!({"name": "Drums"})).unwrap();
    next.recover(&left[0]);
    assert!(next.engine.session().track_by_name("Vocal").is_some() && next.engine.path.is_none());
    let kept = leftovers(&root);
    assert_eq!(kept.len(), 1);
    let mut third = launch(&root);
    third.recover(&kept[0]);
    assert!(third.engine.session().track_by_name("Drums").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file that is only shorter than the session expects still plays as far as it goes: the status says it may be cut off, not only missing (#3413).
#[test]
fn recovering_says_that_a_file_may_be_cut_off() {
    let _one = one_at_a_time();
    let dir = folder("recovery-cut-off");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.engine = soundcraft_engine::demo::demo_engine();
    let path = dir.join("Song").join("Song.scraft");
    first.run("session.save_as", json!({"path": path})).unwrap();
    // The autosave must be newer than the session file, also with coarse timestamps (#579).
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(1);
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(then).unwrap();
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    let audio = dir.join("Song").join(&first.engine.session().sources[0].path);
    std::fs::File::options().write(true).open(&audio).unwrap().set_len(1_000).unwrap();
    let mut next = launch(&root);
    next.recover(&leftovers(&root)[0]);
    assert!(next.ui.status.contains("but 1 audio file(s) are missing or cut off."), "{}", next.ui.status);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closing_the_session_or_quitting_drops_its_autosave() {
    let _one = one_at_a_time();
    let dir = folder("recovery-close");
    let root = dir.join("Autosave");
    for end in ["session.close", "app.quit"] {
        let mut first = launch(&root);
        first.run("track.new", json!({"name": "Vocal"})).unwrap();
        first.close_autosave();
        let mut next = launch(&root);
        let left = next.leftovers[0].clone();
        next.recover(&left);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1, "{end}");
        if end == "session.close" {
            // A script or agent that closes without `replace` keeps the session and its autosave (#3446).
            next.run(end, json!({})).unwrap_err();
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1, "{end} was refused");
        }
        next.run(end, json!({"replace": true})).unwrap();
        next.close_autosave();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0, "{end}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A script isn't asked to save, so its quit leaves unsaved work for the next launch, however it is
/// sent, unless it says to discard it. With nothing unsaved nothing is left behind.
#[test]
fn a_quit_sent_by_a_script_keeps_unsaved_work() {
    let _one = one_at_a_time();
    let dir = folder("recovery-script-quit");
    let root = dir.join("Autosave");
    let command = |params| ("engine.execute", json!({"command": "app.quit", "params": params}));
    for ((method, params), edited, kept) in [
        (("app.quit", json!({})), true, true),
        (("app.quit", json!({"discard": true})), true, false),
        (("app.quit", json!({})), false, false),
        (command(json!({})), true, true),
        (command(json!({"discard": true})), true, false),
        (command(json!({})), false, false),
    ] {
        let mut app = launch(&root);
        if edited {
            app.run("track.new", json!({"name": "Vocal"})).unwrap();
        }
        let (tx, rx) = std::sync::mpsc::channel();
        app = app.with_control(rx);
        let (request, reply) = ControlRequest::new(method, params.clone());
        tx.send(request).unwrap();
        soundcraft_ui_egui::control::drain(&mut app, &egui::Context::default());
        let reply = reply.recv().unwrap();
        assert!(app.quit_requested, "{method} {params}");
        app.close_autosave();
        drop(app);
        let left = leftovers(&root);
        assert_eq!((left.len(), &reply["result"]["unsaved_work_kept"]), (usize::from(kept), &json!(kept)), "{method} {params}, edited: {edited}");
        if let Some(left) = left.first() {
            let mut next = launch(&root);
            next.recover(left);
            assert!(next.engine.session().track_by_name("Vocal").is_some());
            next.run("app.quit", json!({})).unwrap();
            next.close_autosave();
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A take still recording is kept whatever the request says, and the reply says so.
#[test]
fn the_reply_to_a_quit_counts_a_take_still_recording() {
    let _one = one_at_a_time();
    let dir = folder("recovery-script-quit-recording");
    let root = dir.join("Autosave");
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = launch(&root).with_control(rx);
    app.run("track.new", json!({"name": "Vocal"})).unwrap();
    app.engine.transport.recording = true;
    let (request, reply) = ControlRequest::new("app.quit", json!({"discard": true}));
    tx.send(request).unwrap();
    soundcraft_ui_egui::control::drain(&mut app, &egui::Context::default());
    app.close_autosave();
    drop(app);
    assert_eq!(leftovers(&root).len(), 1, "the next launch offers it");
    assert_eq!(reply.recv().unwrap()["result"]["unsaved_work_kept"], true);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An autosave that can't be written keeps nothing, and the reply to a script's quit says so.
#[test]
fn the_reply_to_a_quit_says_when_the_work_couldnt_be_kept() {
    let _one = one_at_a_time();
    let dir = folder("recovery-script-quit-unwritable");
    let root = dir.join("Autosave");
    std::fs::write(&root, b"in the way").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = launch(&root).with_control(rx);
    app.run("track.new", json!({"name": "Vocal"})).unwrap();
    let (request, reply) = ControlRequest::new("app.quit", json!({}));
    tx.send(request).unwrap();
    soundcraft_ui_egui::control::drain(&mut app, &egui::Context::default());
    app.close_autosave();
    drop(app);
    assert!(leftovers(&root).is_empty());
    assert_eq!(reply.recv().unwrap()["result"]["unsaved_work_kept"], false);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn quitting_while_recording_keeps_the_take_for_the_next_launch() {
    let _one = one_at_a_time();
    let dir = folder("recovery-recording");
    let root = dir.join("Autosave");
    let mut app = launch(&root);
    app.run("track.new", json!({"name": "Vocal"})).unwrap();
    app.engine.transport.recording = true;
    assert!(app.run("app.quit", json!({})).is_err(), "Quit waits for the take");
    app.quit_requested = true;
    app.close_autosave();
    assert!(!app.engine.transport.recording);
    assert_eq!(leftovers(&root).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_panic_in_a_frame_autosaves_and_the_app_carries_on() {
    let _one = one_at_a_time();
    let dir = folder("recovery-panic");
    let root = dir.join("Autosave");
    let mut app = launch(&root);
    app.run("track.new", json!({"name": "Vocal"})).unwrap();
    app.guarded(|_| std::panic::panic_any("a bug in a frame"));
    assert!(app.ui.status.contains("autosaved"), "{}", app.ui.status);
    app.guarded(|app| {
        app.run("track.new", json!({"name": "Bass"})).unwrap();
    });
    assert!(app.engine.session().track_by_name("Bass").is_some());
    drop(app);
    let left = leftovers(&root);
    let mut next = launch(&root);
    next.recover(&left[0]);
    assert!(next.engine.session().track_by_name("Vocal").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A launch that finds an unsaved change from an earlier run, as the first test leaves it.
fn launch_with_a_leftover(name: &str) -> (PathBuf, PathBuf, Harness<'static, SoundApp>) {
    let dir = folder(name);
    let root = dir.join("Autosave");
    let path = dir.join("Song.scraft");
    let mut first = launch(&root);
    first.run("session.save_as", json!({"path": path})).unwrap();
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(1);
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(then).unwrap();
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    drop(first);
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            launch(&root),
        );
    h.run_steps(4);
    (dir, root, h)
}

#[test]
fn the_recovery_question_is_a_modal_alert_that_takes_the_keyboard_and_escape_keeps_the_work() {
    let _one = one_at_a_time();
    let (dir, root, mut h) = launch_with_a_leftover("recovery-keyboard");
    let alert = h.get_by_role_and_label(Role::AlertDialog, "Recover Unsaved Work");
    assert!(alert.accesskit_node().is_modal(), "the question is modal");
    let area = alert.rect();
    assert!(h.get_by_label("Recover").is_focused(), "the question starts on its default button");
    for _ in 0..4 {
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
        let focused = h.query_all(by().predicate(|n| n.is_focused())).next().expect("something has the focus");
        assert!(area.contains(focused.rect().center()), "Tab stays inside the question, but reached {:?}", focused.accesskit_node().label());
    }
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::AlertDialog, "Recover Unsaved Work").is_none(), "Escape closes the question");
    assert!(!leftovers(&root).is_empty(), "closing the question keeps the autosave for the next run");
    let _ = std::fs::remove_dir_all(&dir);
}

fn track_names(h: &Harness<'_, SoundApp>) -> Vec<String> {
    h.state().engine.session().tracks.iter().map(|t| t.name.clone()).collect()
}

#[test]
fn space_after_a_click_in_the_edit_window_keeps_the_session_beside_the_question() {
    let _one = one_at_a_time();
    let (dir, root, mut h) = launch_with_a_leftover("recovery-aside");
    h.state_mut().run("track.new", json!({"name": "Drums"})).unwrap();
    h.run_steps(2);
    let empty = egui::pos2(1000.0, 800.0);
    h.hover_at(empty);
    h.run_steps(1);
    h.drag_at(empty);
    h.run_steps(1);
    h.drop_at(empty);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::AlertDialog, "Recover Unsaved Work").is_some(), "the question stays open");
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    assert_eq!(track_names(&h), ["Drums"], "Space belongs to the session, not to Recover");
    assert!(!leftovers(&root).is_empty(), "the unsaved work is still offered");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dialog_takes_typing_and_escape_beside_the_question() {
    let _one = one_at_a_time();
    let (dir, _, mut h) = launch_with_a_leftover("recovery-dialog");
    h.state_mut().run("track.new", json!({"name": "Drums"})).unwrap();
    let id = h.state().engine.session().tracks[0].id;
    for (key, name) in [(egui::Key::Escape, "Drums"), (egui::Key::Enter, "Kick")] {
        h.state_mut().dialogs.open_rename_track(id, "Drums");
        h.run_steps(4);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.event(egui::Event::Text("Kick".into()));
        h.run_steps(2);
        h.key_press(key);
        h.run_steps(4);
        assert!(h.state().dialogs.open.is_none(), "{key:?} closes the rename");
        assert_eq!(track_names(&h), [name], "{key:?} went to the rename");
        assert!(h.query_by_role_and_label(Role::AlertDialog, "Recover Unsaved Work").is_some(), "{key:?} left the question open");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_held_enter_answers_one_question_only() {
    let _one = one_at_a_time();
    let (dir, _, mut h) = launch_with_a_leftover("recovery-held");
    let mut second = h.state().leftovers[0].clone();
    second.name = "Other".into();
    h.state_mut().leftovers.push(second);
    let enter = |repeat| egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat, modifiers: egui::Modifiers::NONE };
    h.event(enter(false));
    h.run_steps(3);
    assert_eq!(h.state().leftovers.len(), 1, "Enter answers the question it was pressed for");
    for _ in 0..4 {
        h.event(enter(true));
        h.run_steps(1);
    }
    assert_eq!(h.state().leftovers.len(), 1, "its repeats don't answer the next one");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn space_after_a_dropped_file_keeps_the_session_beside_the_question() {
    let _one = one_at_a_time();
    let (dir, _, mut h) = launch_with_a_leftover("recovery-drop");
    let wav = dir.join("Door.wav");
    let sound = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 48_000]; 2] };
    std::fs::write(&wav, craft_audio::encode(&sound, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
    // What the app runs for a file dropped on its window.
    soundcraft_ui_egui::dialogs::open_path(h.state_mut(), &wav);
    for _ in 0..600 {
        h.run_steps(1);
        if !track_names(&h).is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run_steps(3);
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(track_names(&h), ["Door"], "Space must not press Recover");
}

#[test]
fn space_after_a_recovery_leaves_the_next_question_alone() {
    let _one = one_at_a_time();
    let (dir, _, mut h) = launch_with_a_leftover("recovery-next");
    let mut second = h.state().leftovers[0].clone();
    second.name = "Other".into();
    h.state_mut().leftovers.push(second);
    h.get_by_label("Recover").click();
    h.run_steps(3);
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    let asked = h.state().leftovers.len();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(asked, 1, "Space must not answer the next question");
}

/// A file dropped on the window is the session's from the start, also while it is still being read.
#[test]
fn space_while_a_dropped_file_is_read_keeps_the_session_beside_the_question() {
    let _one = one_at_a_time();
    let (dir, _, mut h) = launch_with_a_leftover("recovery-reading");
    let wav = dir.join("Door.wav");
    let sound = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 48_000]; 2] };
    std::fs::write(&wav, craft_audio::encode(&sound, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
    soundcraft_ui_egui::dialogs::open_path(h.state_mut(), &wav);
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    let asked = h.state().leftovers.len();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(asked, 1, "Space must not answer the question");
}

#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        Err("read from its path".into())
    }
}

/// A key pressed in the very frame a file is dropped is the session's as well.
#[test]
fn space_in_the_frame_of_a_drop_leaves_the_question_alone() {
    let _one = one_at_a_time();
    let (dir, _, mut h) = launch_with_a_leftover("recovery-drop-frame");
    h.input_mut().dropped_files.push(std::sync::Arc::new(Dropped(dir.join("Door.wav"))));
    h.event(egui::Event::Key { key: egui::Key::Space, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(1);
    let asked = h.state().leftovers.len();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(asked, 1, "Space must not answer the question");
}

/// The next question doesn't take the keyboard during a take: on Discard, Space deletes the work it asks about.
#[test]
fn space_during_a_take_leaves_the_next_question_alone() {
    let _one = one_at_a_time();
    let (dir, _, mut h) = launch_with_a_leftover("recovery-take");
    let mut second = h.state().leftovers[0].clone();
    second.name = "Other".into();
    // Nothing there to delete: only whether it was answered counts.
    second.dir = dir.join("Other");
    h.state_mut().leftovers.push(second);
    h.state_mut().engine.transport.recording = true;
    h.run_steps(2);
    h.get_by_label("Discard").click();
    h.run_steps(3);
    assert_eq!(h.state().leftovers.len(), 1, "the first question is answered");
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    let asked = h.state().leftovers.len();
    h.state_mut().engine.transport.recording = false;
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(asked, 1, "Space must not press Discard");
}

/// Recovering a session loads its plugins again, so the one that was running at the crash is named first.
#[test]
fn the_plugin_that_was_running_at_a_crash_is_named_before_recovery_is_offered() {
    use soundcraft_dsp::plugin_activity::{Action, Note};
    let _one = one_at_a_time();
    let dir = folder("recovery-plugin");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    drop(first);

    let mut app = launch(&root);
    assert!(!app.leftovers.is_empty());
    let note = Note { plugin: "Bad Reverb".into(), format: "VST3".into(), action: Action::OpenWindow };
    app.engine.plugin_crashes = vec![note.clone()];
    let second = Note { plugin: "Bad Delay".into(), format: "CLAP".into(), action: Action::SetUp };
    app.plugin_crash_notices = vec![note, second];
    // A session given at launch or dropped on the window may hold the same plugin.
    let song = dir.join("Song.scraft");
    let mut other = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    other.run("session.save_as", json!({"path": song})).unwrap();
    soundcraft_ui_egui::dialogs::open_path(&mut app, &song);
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    assert!(h.query_by_label_contains("Bad Reverb").is_some() && h.query_by_label("Recover").is_none());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label_contains("Bad Reverb").is_none(), "Escape closes a notice");
    assert!(h.query_by_label_contains("Bad Delay").is_some() && h.query_by_label("Recover").is_none(), "and only that one");
    assert_eq!(h.state().engine.path, None, "nothing is opened before every notice was seen");
    // An agent's click, whose folders don't hold the session: the person gave it at launch.
    let elsewhere = folder("recovery-plugin-agent");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let roots = soundcraft_engine::file_access::AutomationRoots::new(&[elsewhere.as_path()], &[]).unwrap();
    soundcraft_engine::file_access::confine(roots.as_ref(), || {
        h.get_by_label("OK").click();
        h.run_steps(3);
    });
    // The session is read on a thread of its own, which can take a while.
    for _ in 0..500 {
        if h.state().engine.path.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.run_steps(2);
    }
    let _ = std::fs::remove_dir_all(&elsewhere);
    assert!(h.query_by_label_contains("Bad Delay").is_none() && h.query_by_label("Recover").is_some());
    assert_eq!(h.state().engine.path, Some(song.to_string_lossy().into_owned()));
    let told = h.state_mut().run("plugins.last_crash", json!({})).unwrap();
    assert_eq!(
        told["plugins"],
        json!([{"plugin": "Bad Reverb", "format": "VST3", "action": "open_window", "switched_off": false}]),
        "still told to automation"
    );
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The session that held the crashed plugin opens again with that plugin switched off, by name, and keeps its settings.
#[test]
fn a_session_opens_with_the_crashed_plugin_switched_off_and_its_settings_kept() {
    use soundcraft_dsp::plugin_activity::{Action, Note, hold, is_held};
    const GAIN: &str = "clap:org.soundcraft.test.gain";
    let _one = one_at_a_time();
    clap_fixture::fixture_dir();
    let dir = folder("recovery-held");
    let song = dir.join("Song.scraft");
    let state: Vec<u8> = [0.25_f64, 0.0].into_iter().flat_map(f64::to_le_bytes).collect();
    let kept = |app: &SoundApp| app.engine.session().tracks[0].mixer.inserts[0].as_ref().and_then(soundcraft_model::Insert::state_bytes);
    let mut first = launch(&dir.join("Autosave"));
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    let mut insert = soundcraft_model::Insert::new(GAIN);
    insert.set_state_bytes(&state);
    first.engine.session_mut().tracks[0].mixer.inserts[0] = Some(insert);
    first.run("session.save_as", json!({"path": song})).unwrap();
    drop(first);

    let note = Note { plugin: "Fixture Gain".into(), format: "CLAP".into(), action: Action::RestoreState };
    hold(std::slice::from_ref(&note));
    let player = soundcraft_playback::Player::new(soundcraft_engine::Engine::default().session_arc());
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), Some(player), Services::default());
    app.engine.plugin_crashes = vec![note.clone()];
    app.plugin_crash_notices = vec![note];
    app.run("session.open", json!({"path": song})).unwrap();
    app.run("window.mix", json!({})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    assert!(h.state().player().unwrap().capture_states().is_empty(), "not loaded");
    let slot = |h: &Harness<'_, SoundApp>| h.get_by_label("Insert A for Vocal").value().unwrap_or_default();
    assert!(slot(&h).contains("Fixture Gain") && slot(&h).contains("switched off"), "{}", slot(&h));
    let id = h.state().engine.session().tracks[0].id.0;
    h.get_by_label("Insert A for Vocal").click();
    h.run_steps(2);
    let said = &h.state().ui.announcement;
    assert!(said.contains("Fixture Gain is switched off"), "a screen reader hears why no window opens: {said}");
    let refused = h.state_mut().run("window.plugin", json!({"track": id, "slot": 0})).unwrap_err();
    assert!(refused.contains("Fixture Gain") && refused.contains("switched off"), "{refused}");
    for (command, at) in [("automation.set_point", json!({"at": 0})), ("automation.write_range", json!({"start": 0, "end": 100}))] {
        let mut point = json!({"track": id, "param": "plugin:a:Gain", "value": 1.0});
        point.as_object_mut().unwrap().extend(at.as_object().unwrap().clone());
        let refused = h.state_mut().run(command, point).unwrap_err();
        assert!(refused.contains("plugins.load_again"), "a value its range isn't known for: {refused}");
    }
    let bounce = json!({"path": dir.join("Mix.wav"), "end": 4800, "replace": true});
    assert_eq!(h.state_mut().run("file.bounce_mix", bounce.clone()).unwrap()["left_out"], json!(["Fixture Gain"]));
    h.state_mut().run("session.save", json!({})).unwrap();
    let mut again = launch(&dir.join("Autosave"));
    again.run("session.open", json!({"path": song})).unwrap();
    assert_eq!(kept(&again), Some(state.clone()), "saved without the plugin, with its settings");

    h.get_by_label("Load It Anyway").click();
    h.run_steps(3);
    assert!(!is_held("CLAP", "Fixture Gain") && h.state().plugin_crash_notices.is_empty());
    assert_eq!(h.state().player().unwrap().capture_states().first().map(|(_, _, s)| s.clone()), Some(state));
    assert!(!slot(&h).contains("switched off"));
    assert!(h.state_mut().run("file.bounce_mix", bounce).unwrap().get("left_out").is_none());
    assert!(h.state_mut().run("plugins.load_again", json!({"plugin": "Fixture Gain", "format": "CLAP"})).is_err());
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// After a crash during playback nothing is known about which plugin it was: the session waits for the answer, opens with
/// all of them off and their settings kept, and they come back alone or together.
#[test]
fn after_a_crash_during_playback_the_session_can_open_with_every_installed_plugin_off() {
    use soundcraft_dsp::plugin_activity::{all_held, finish, hold_all, start, take_previous};
    const GAIN: &str = "clap:org.soundcraft.test.gain";
    const SYNTH: &str = "clap:org.soundcraft.test.synth";
    let _one = one_at_a_time();
    clap_fixture::fixture_dir();
    let dir = folder("recovery-playing");
    let song = dir.join("Night Drive.scraft");
    let notes = dir.join("notes");
    let state: Vec<u8> = [0.25_f64, 0.0].into_iter().flat_map(f64::to_le_bytes).collect();
    let mut first = launch(&dir.join("Autosave"));
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.run("track.new", json!({"kind": "instrument", "name": "Keys"})).unwrap();
    let mut insert = soundcraft_model::Insert::new(GAIN);
    insert.set_state_bytes(&state);
    first.engine.session_mut().tracks[0].mixer.inserts[0] = Some(insert);
    first.engine.session_mut().tracks[1].instrument = Some(soundcraft_model::Insert::new(SYNTH));
    first.run("session.save_as", json!({"path": song})).unwrap();
    drop(first);
    let window = |app: SoundApp| {
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        )
    };
    let crashed = || {
        hold_all();
        let player = soundcraft_playback::Player::new(soundcraft_engine::Engine::default().session_arc());
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), Some(player), Services::default());
        app.playback_crash = Some("Night Drive".to_owned());
        soundcraft_ui_egui::dialogs::open_path(&mut app, &song);
        app.run("window.mix", json!({})).unwrap();
        let mut h = window(app);
        h.run_steps(3);
        h
    };
    let loaded = |h: &Harness<'_, SoundApp>| h.state().player().unwrap().capture_states().len();
    let slot = |h: &Harness<'_, SoundApp>| h.get_by_label("Insert A for Vocal").value().unwrap_or_default();
    let synth_off = |h: &Harness<'_, SoundApp>| h.state().engine.switched_off_plugins().contains(&"Fixture Synth".to_owned());

    let mut h = crashed();
    assert!(h.query_by_label_contains("while “Night Drive” was playing").is_some());
    assert_eq!(h.state().engine.path, None, "the session waits for the answer");
    assert!(h.query_by_label("Turn Plugins On").is_none(), "not next to the question");
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(h.state().engine.path.is_some() && h.state().playback_crash.is_none());
    assert!(loaded(&h) == 0 && synth_off(&h));
    assert!(slot(&h).contains("Fixture Gain") && slot(&h).contains("switched off"), "{}", slot(&h));

    // Only what runs through an installed plugin is put on record.
    start(&notes).unwrap();
    h.state_mut().run("transport.play", json!({})).unwrap();
    h.run_steps(2);
    let on_record = || std::fs::read_dir(&notes).unwrap().flatten().map(|f| f.metadata().unwrap().len()).sum::<u64>();
    assert!(h.state().is_playing());
    assert_eq!(on_record(), 0, "SoundCraft's own plugins can't be the cause");
    h.state_mut().run("transport.stop", json!({})).unwrap();
    h.run_steps(2);

    h.state_mut().run("session.save", json!({})).unwrap();
    let mut again = launch(&dir.join("Autosave"));
    again.run("session.open", json!({"path": song})).unwrap();
    let kept = again.engine.session().tracks[0].mixer.inserts[0].as_ref().and_then(soundcraft_model::Insert::state_bytes);
    assert_eq!(kept, Some(state.clone()), "saved while they are off, with their settings");

    h.get_by_label("Insert A for Vocal").click_secondary();
    h.run_steps(3);
    h.get_by_label("Turn On This Plugin").click();
    h.run_steps(4);
    let back = h.state().player().unwrap().capture_states();
    assert_eq!(back.iter().map(|(_, _, s)| s.clone()).collect::<Vec<_>>(), [state], "that one, with its settings");
    assert!(all_held() && synth_off(&h) && h.query_by_label("Turn Plugins On").is_some());

    h.state_mut().run("transport.play", json!({})).unwrap();
    h.run_steps(2);
    assert!(h.state().is_playing() && on_record() > 0, "now one of them could be");
    h.state_mut().run("transport.stop", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(on_record(), 0);
    finish();
    assert_eq!(take_previous(&notes), soundcraft_dsp::plugin_activity::Previous::default());

    h.get_by_label("Turn Plugins On").click();
    h.run_steps(4);
    assert!(loaded(&h) == 1 && !synth_off(&h));
    assert!(!all_held() && h.query_by_label("Turn Plugins On").is_none());
    drop(h);

    // One at a time: the last one of the session ends it, also when it is bypassed.
    let mut h = crashed();
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    h.state_mut().engine.session_mut().tracks[0].mixer.inserts[0].as_mut().unwrap().bypass = true;
    let one = h.state_mut().run("plugins.load_again", json!({"plugin": "Fixture Synth", "format": "CLAP"})).unwrap();
    h.run_steps(3);
    assert!(one.get("all").is_none() && all_held() && h.query_by_label("Turn Plugins On").is_some(), "{one}");
    h.get_by_label("Insert A for Vocal").click_secondary();
    h.run_steps(3);
    h.get_by_label("Turn On This Plugin").click();
    h.run_steps(4);
    assert!(!all_held() && h.query_by_label("Turn Plugins On").is_none(), "nothing is off anymore");
    drop(h);

    let mut h = crashed();
    h.get_by_label("Open as Usual").click();
    h.run_steps(4);
    assert!(h.state().engine.path.is_some() && !all_held());
    assert!(loaded(&h) == 1 && !synth_off(&h));
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// With an instrument switched off after a crash, Commit asks first, since the new track is silent, and Write to
/// All Enabled leaves the instrument's automation alone: the value it stands at isn't known.
#[test]
fn a_switched_off_instrument_is_not_committed_unasked_nor_written_over() {
    use soundcraft_dsp::plugin_activity::{Action, Note, hold, release};
    const SYNTH: &str = "clap:org.soundcraft.test.synth";
    let _one = one_at_a_time();
    clap_fixture::fixture_dir();
    let dir = folder("recovery-commit");
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let id = app.run("track.new", json!({"kind": "instrument", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.engine.session_mut().tracks[0].instrument = Some(soundcraft_model::Insert::new(SYNTH));
    let clip = app.run("midi.new_clip", json!({"track": id, "start": 0, "end": 48_000})).unwrap()["clip"].clone();
    app.run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 480})).unwrap();
    app.run("automation.set_point", json!({"track": id, "param": "plugin:instrument:Volume", "at": 0, "value": 0.5})).unwrap();
    app.run("automation.set_point", json!({"track": id, "param": "plugin:instrument:Volume", "at": 24_000, "value": 0.7})).unwrap();
    let lane = |app: &SoundApp| {
        let lanes = &app.engine.session().tracks[0].automation;
        lanes.iter().find(|l| matches!(l.param, soundcraft_model::AutoParam::Plugin { .. })).unwrap().clone()
    };
    let before = lane(&app);
    app.run("edit.select", json!({"tracks": [id], "start": 0, "end": 48_000})).unwrap();

    hold(&[Note { plugin: "Fixture Synth".into(), format: "CLAP".into(), action: Action::Load }]);
    for all in ["automation.write_to_all", "edit.automation_trim_to_all", "edit.automation_glide_to_all"] {
        app.ui.status.clear();
        assert_eq!(app.run(all, json!({"start": 1000, "end": 40_000})).unwrap()["left_out"], json!(["Fixture Synth"]), "{all}");
        assert!(app.ui.status.contains("automation of Fixture Synth stays"), "{all}: {}", app.ui.status);
        assert_eq!(lane(&app), before, "{all}");
    }
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    let commit = |h: &mut Harness<'_, SoundApp>| {
        h.key_press_modifiers(egui::Modifiers::ALT | egui::Modifiers::SHIFT, egui::Key::C);
        h.run_steps(3);
    };
    let tracks = |h: &Harness<'_, SoundApp>| h.state().engine.session().tracks.len();
    commit(&mut h);
    assert_eq!(tracks(&h), 1, "nothing before the answer");
    let asked = "“Fixture Synth” is switched off because SoundCraft closed unexpectedly while using it. Committing “Keys” gives you a silent track";
    assert!(h.query_by_label_contains(asked).is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Commit Anyway").is_none() && tracks(&h) == 1);
    commit(&mut h);
    h.get_by_label("Commit Anyway").click();
    h.run_steps(3);
    assert_eq!(tracks(&h), 2);
    let without = "Rendered without Fixture Synth, switched off after a crash.";
    assert_eq!(h.state().ui.status, without);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    soundcraft_ui_egui::bounce::start(h.state_mut(), &json!({"path": dir.join("Mix.wav"), "end": 4800, "replace": true}));
    for _ in 0..500 {
        h.run_steps(1);
        if h.state().bounce.is_none() {
            break;
        }
    }
    let status = &h.state().ui.status;
    assert!(status.starts_with(&format!("{without} Bounced ")), "what is missing comes first: {status}");
    assert_eq!(h.state_mut().run("track.commit", json!({"tracks": [id]})).unwrap()["left_out"], json!(["Fixture Synth"]));
    h.state_mut().run("edit.undo", json!({})).unwrap();

    assert!(release("CLAP", "Fixture Synth"));
    h.state_mut().run("edit.select", json!({"tracks": [id], "start": 0, "end": 48_000})).unwrap();
    commit(&mut h);
    assert_eq!(tracks(&h), 2, "nothing to ask with the instrument loaded");
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A session opened while a crash notice is up is the later choice: closing the notice doesn't open the launch file over it.
#[test]
fn a_session_opened_before_the_crash_notice_is_closed_stays_open() {
    let _one = one_at_a_time();
    let dir = folder("recovery-later-choice");
    let mut app = launch(&dir.join("Autosave"));
    app.open_after_crash_notice = vec![(dir.join("Launch.scraft"), None)];
    app.run("session.new", json!({})).unwrap();
    assert!(app.open_after_crash_notice.is_empty());
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A switched-off plugin that is bypassed, or on an inactive track, would not be heard anyway: nothing asks or warns.
#[test]
fn a_switched_off_plugin_that_plays_no_part_is_not_missed() {
    use soundcraft_dsp::plugin_activity::{Action, Note, hold, release};
    let _one = one_at_a_time();
    clap_fixture::fixture_dir();
    let dir = folder("recovery-bypassed");
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let id = app.run("track.new", json!({"name": "Vocal"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.engine.session_mut().tracks[0].mixer.inserts[0] = Some(soundcraft_model::Insert::new("clap:org.soundcraft.test.gain"));
    hold(&[Note { plugin: "Fixture Gain".into(), format: "CLAP".into(), action: Action::Load }]);
    // (bypassed, insert active, track inactive, missed)
    for (bypass, active, inactive, missed) in
        [(false, true, false, true), (true, true, false, false), (false, false, false, false), (false, true, true, false)]
    {
        let track = &mut app.engine.session_mut().tracks[0];
        track.inactive = inactive;
        let insert = track.mixer.inserts[0].as_mut().unwrap();
        (insert.bypass, insert.active) = (bypass, active);
        let case = format!("bypass {bypass}, active {active}, track inactive {inactive}");
        assert_eq!(app.dialogs.open_commit(&app.engine, "track.commit", vec![soundcraft_model::TrackId(id)]), missed, "{case}");
        let reply = app.run("file.bounce_mix", json!({"path": dir.join("Mix.wav"), "end": 4800, "replace": true})).unwrap();
        assert_eq!(reply.get("left_out").is_some(), missed, "{case}");
    }
    release("CLAP", "Fixture Gain");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A bounce names the switched-off plugins of the tracks heard in it, as they were when it began.
#[test]
fn a_bounce_names_only_the_switched_off_plugins_it_is_without() {
    use soundcraft_dsp::plugin_activity::{Action, Note, hold, release};
    // A plugin of its own: once loaded, one stays known, and the other tests here start with theirs switched off.
    let _one = one_at_a_time();
    clap_fixture::fixture_dir();
    let dir = folder("recovery-heard");
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("mix.new_bus", json!({"name": "Sub"})).unwrap();
    app.run("track.new", json!({"name": "Vocal"})).unwrap();
    app.run("track.new", json!({"name": "Drums"})).unwrap();
    app.run("track.output", json!({"tracks": ["Drums"], "output": "Sub"})).unwrap();
    app.engine.session_mut().tracks[0].mixer.inserts[0] = Some(soundcraft_model::Insert::new("clap:org.soundcraft.test.mono_in"));
    hold(&[Note { plugin: "Fixture Mono In".into(), format: "CLAP".into(), action: Action::Load }]);
    let path = dir.join("Mix.wav");
    let left_out = |app: &mut SoundApp, source: &str| {
        app.run("file.bounce_mix", json!({"path": path, "source": source, "end": 4800, "replace": true})).unwrap().get("left_out").cloned()
    };
    assert_eq!(left_out(&mut app, "main"), Some(json!(["Fixture Mono In"])));
    assert_eq!(left_out(&mut app, "Sub"), None, "only Drums is in it");
    let stems = |app: &mut SoundApp| app.run("file.bounce_stems", json!({"dir": dir, "end": 4800})).unwrap().get("left_out").cloned();
    assert_eq!(stems(&mut app), Some(json!(["Fixture Mono In"])));
    app.engine.session_mut().tracks[0].mixer.mute = true;
    assert_eq!(left_out(&mut app, "main"), None, "its track is muted");
    assert_eq!(stems(&mut app), None, "a muted track has no stem");
    app.engine.session_mut().tracks[0].mixer.mute = false;

    // The song and the plugin change while the bounce runs.
    assert!(soundcraft_ui_egui::bounce::start(&mut app, &json!({"path": path, "end": 4800, "replace": true})));
    app.engine.session_mut().tracks[0].mixer.inserts[0] = None;
    release("CLAP", "Fixture Mono In");
    let ctx = egui::Context::default();
    for _ in 0..500 {
        soundcraft_ui_egui::bounce::step(&mut app, &ctx);
        if app.bounce.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.ui.status.starts_with("Rendered without Fixture Mono In"), "{}", app.ui.status);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Trim to Current and Glide to Current leave a switched-off plugin's automation alone, like the All Enabled ones.
#[test]
fn trim_and_glide_to_current_leave_a_switched_off_plugins_automation() {
    use soundcraft_dsp::plugin_activity::{Action, Note, hold, release};
    let _one = one_at_a_time();
    clap_fixture::fixture_dir();
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let id = app.run("track.new", json!({"name": "Vocal"})).unwrap()["tracks"][0].as_u64().unwrap();
    // Held before anything asks about the plugin, as at a launch after a crash.
    hold(&[Note { plugin: "Fixture Gain".into(), format: "CLAP".into(), action: Action::Load }]);
    let gain = soundcraft_model::AutoParam::Plugin { slot: 0, param: "1".into() };
    let track = &mut app.engine.session_mut().tracks[0];
    track.mixer.inserts[0] = Some(soundcraft_model::Insert::new("clap:org.soundcraft.test.gain"));
    for (at, value) in [(0, 1.5), (24_000, 1.7)] {
        track.lane_mut(&gain).set_point(at, value);
    }
    app.run("track.view", json!({"track": id, "view": "plugin:a:1"})).unwrap();
    let mut after = Vec::new();
    for current in ["edit.automation_trim_to_current", "edit.automation_glide_to_current"] {
        let before = app.engine.session_arc();
        let _ = app.run(current, json!({"tracks": [id], "start": 1000, "end": 40_000}));
        after.push(app.engine.session().tracks[0].lane(&gain).unwrap().value_at(30_000, -1.0));
        *app.engine.session_mut() = (*before).clone();
    }
    release("CLAP", "Fixture Gain");
    assert_eq!(after, [1.7, 1.7], "after Trim and after Glide");
}

/// Recover used to delete the note about an unfinished recording when it couldn't read it, without
/// a word. Now it says so, and the take is placed once the note can be read.
#[test]
fn a_recording_note_that_can_not_be_read_is_kept_and_reported() {
    use soundcraft_engine::{autosave, io};
    let _one = one_at_a_time();
    let dir = folder("recovery-damaged-note");
    for (case, damage) in [("cut-off", &b"{\"start\": 4"[..]), ("empty", &b""[..])] {
        let root = dir.join(case).join("Autosave");
        let mut first = launch(&root);
        first.run("track.new", json!({"name": "Vocal", "format": "mono"})).unwrap();
        let path = root.join("Untitled").join("Audio Files").join("Vocal_01.wav");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let take = io::Take { track: first.engine.session().tracks[0].id, path: path.clone(), channels: 1 };
        std::fs::write(&path, [io::take_header(&path, 48_000, 1, 480).unwrap(), vec![0; 1_920]].concat()).unwrap();
        let plan = io::Recording { start: 1_000, pass: None, punch: None, rate: 48_000, takes: vec![take] };
        let writer = autosave::Autosaver::new(root.clone());
        writer.write(first.engine.session_arc(), None, Some(plan));
        writer.flush().unwrap();
        drop(writer);
        let left = leftovers(&root).remove(0);
        let note = left.dir.join("recording.json");
        let whole = std::fs::read(&note).unwrap();
        std::fs::write(&note, damage).unwrap();
        // A Save As while it recorded: the session would record elsewhere now, the take is where it was.
        let saved_as = autosave::Leftover { origin: Some(dir.join(case).join("Moved/Song.scraft").display().to_string()), ..left.clone() };
        let mut next = launch(&root);
        next.recover(&saved_as);
        assert!(next.engine.session().track_by_name("Vocal").is_some());
        assert!(next.ui.status.contains(&path.parent().unwrap().display().to_string()), "{case}: {}", next.ui.status);
        assert_eq!(std::fs::read(&note).unwrap(), damage, "{case}");
        std::fs::write(&note, whole).unwrap();
        next.recover(&left);
        assert_eq!(next.engine.session().tracks[0].clips().len(), 1, "{case}: {}", next.ui.status);
        assert!(!note.exists(), "{case}: nothing is left to recover");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
