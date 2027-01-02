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

fn window(root: &Path) -> Harness<'static, SoundApp> {
    Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        launch(root),
    )
}

#[test]
fn an_exit_without_quit_offers_unsaved_changes_at_the_next_launch() {
    let _one = one_at_a_time();
    let dir = folder("recovery-quit");
    let root = dir.join("Autosave");
    let path = dir.join("Song.scraft");
    let mut first = launch(&root);
    first.run("session.save_as", json!({"path": path})).unwrap();
    // Keep the original eligible for an in-place save even with coarse timestamps (#579).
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
fn saving_with_missing_audio_announces_the_retained_folder_once() {
    use egui::accesskit::{Live, Role};
    use soundcraft_engine::{Engine, autosave::Autosaver, io};
    let _one = one_at_a_time();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Recovery");
    let project = dir.path().join("Source/Song.scraft");
    let mut e = Engine::default();
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 480]] };
    io::add_source(e.session_mut(), "Vocal", audio, None, soundcraft_model::FileFormat::Wav);
    io::save_session(&mut e, project.to_str().unwrap()).unwrap();
    // With the same time as the autosave, the project counts as saved after it and nothing is offered.
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(1);
    std::fs::File::options().write(true).open(&project).unwrap().set_modified(then).unwrap();
    let writer = Autosaver::new(root.clone());
    writer.write(e.session_arc(), e.path.clone(), None);
    writer.flush().unwrap();
    drop(writer);
    drop(e);
    std::fs::rename(dir.path().join("Source/Audio Files"), dir.path().join("Offline")).unwrap();
    let left = leftovers(&root).remove(0);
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
    assert!(h.state().engine.path.is_none());
    assert!(h.state_mut().run("session.save_as", json!({"path":project.join("Blocked.scraft")})).is_err());
    assert!(leftovers(&root).contains(&left));
    let result = h.state_mut().run("session.save_as", json!({"path":dir.path().join("Copy.scraft")})).unwrap();
    assert_eq!(result["recovery_folder"], json!(left.dir));
    assert_eq!(result["recovery_acknowledged"], true);
    h.run_steps(3);
    let notice = &h.state().ui.status;
    assert!(notice.contains(&*left.dir.to_string_lossy()), "{notice}");
    let status = h.get_by_role_and_label(Role::Status, notice.as_str());
    assert_eq!(status.accesskit_node().data().live(), Some(Live::Polite));
    assert!(left.dir.join("session.scraft").is_file());
    assert!(eventually(|| leftovers(&root).is_empty()));
    assert!(h.state_mut().run("session.save", json!({})).unwrap().get("recovery_folder").is_none());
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

/// An agent recovers and discards in the window what the question at launch offers.
#[test]
fn the_recovery_commands_do_what_the_question_does() {
    let _one = one_at_a_time();
    let dir = folder("recovery-commands");
    let root = dir.join("Autosave");
    for name in ["Vocal", "Bass"] {
        let mut app = launch(&root);
        app.run("track.new", json!({"name": name})).unwrap();
        app.close_autosave();
    }
    let mut app = launch(&root);
    app.engine.recovery.folder = Some(root.clone());
    let found = app.run("session.recovery.list", json!({})).unwrap()["found"].clone();
    assert_eq!((found.as_array().unwrap().len(), app.leftovers.len()), (2, 2));
    let opened = app.run("session.recovery.open", json!({"dir": found[0]["dir"]})).unwrap();
    assert!(opened["removed"] == true && app.engine.is_dirty() && app.engine.session().tracks.len() == 1, "{opened}");
    assert_eq!(app.leftovers.len(), 1);
    app.run("session.recovery.discard", json!({"dir": found[1]["dir"]})).unwrap();
    assert!(app.leftovers.is_empty() && leftovers(&root).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recovered_work_that_could_not_be_autosaved_says_so_and_stays() {
    let _one = one_at_a_time();
    let dir = folder("recovery-unwritten");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    let blocked = dir.join("blocked");
    std::fs::write(&blocked, "").unwrap();
    let mut app = launch(&blocked);
    app.engine.recovery.folder = Some(root.clone());
    let left = leftovers(&root);
    app.run("track.new", json!({"name": "Mine"})).unwrap();
    assert!(app.run("session.recovery.open", json!({"dir": left[0].dir})).is_err());
    assert!(app.engine.session().track_by_name("Mine").is_some(), "unsaved changes stay unless told otherwise");
    // Told to drop them, it goes on although they can't be autosaved either.
    let opened = app.run("session.recovery.open", json!({"dir": left[0].dir, "replace": true})).unwrap();
    assert!(app.engine.session().track_by_name("Vocal").is_some());
    let why = opened["autosave_error"].as_str().unwrap();
    assert!(opened["removed"] == false && app.ui.status.contains(why), "{opened} {}", app.ui.status);
    assert_eq!(leftovers(&root).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn discarding_work_another_soundcraft_is_recovering_says_that() {
    let _one = one_at_a_time();
    let dir = folder("recovery-held");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    let app = launch(&root);
    let left = app.leftovers[0].clone();
    let held = soundcraft_engine::autosave::claim(&left).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    h.get_by_label("Discard").click();
    h.run_steps(3);
    h.get_by_label("Delete all recovery versions").click();
    h.run_steps(3);
    assert_eq!(h.state().ui.status, format!("Another SoundCraft is using “{}” right now.", left.name));
    drop(held);
    assert_eq!(leftovers(&root).len(), 1, "nothing was deleted");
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
    // Keep the original eligible for an in-place save even with coarse timestamps (#579).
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

/// A movie that is away is called a movie, so nobody looks for an audio file that is fine (#4688).
#[test]
fn recovering_tells_missing_movies_from_audio_files() {
    let _one = one_at_a_time();
    let dir = folder("recovery-movie-away");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.engine = soundcraft_engine::demo::demo_engine();
    let path = dir.join("Song").join("Song.scraft");
    first.run("session.save_as", json!({"path": path})).unwrap();
    let movie = dir.join("Away.mp4").to_string_lossy().into_owned();
    first.engine.session_mut().videos.push(soundcraft_model::VideoSource {
        id: soundcraft_model::SourceId(9_999),
        name: "Away.mp4".into(),
        path: movie,
        width: 64,
        height: 48,
        frame_rate: 24.0,
        duration: 2.0,
        codec: "h264".into(),
        offline: None,
    });
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    let status = || {
        let mut next = launch(&root);
        next.recover(&leftovers(&root)[0]);
        next.ui.status.clone()
    };
    let only = status();
    assert!(only.contains("1 movie(s)") && !only.contains("audio file"), "{only}");
    std::fs::remove_file(dir.join("Song").join(&first.engine.session().sources[0].path)).unwrap();
    let both = status();
    assert!(both.contains("1 audio file(s)") && both.contains("1 movie(s)"), "{both}");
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

fn recovered_with_scoped_save(root: &Path, project: &Path, by_command: bool) -> SoundApp {
    use soundcraft_engine::file_access::{AutomationRoots, confine};
    let mut first = launch(root);
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    let mut app = launch(root);
    let left = app.leftovers.remove(0);
    if by_command {
        app.engine.recovery.folder = Some(root.to_path_buf());
        app.engine.recovery.keeper = soundcraft_engine::recovery::Keeper::Window;
        app.run("session.recovery.open", json!({"dir": left.dir})).unwrap();
    } else {
        app.recover(&left);
    }
    assert!(app.engine.needs_recovery_copy());
    confine(Some(&AutomationRoots::local()), || app.run("session.save_as", json!({"path": project}))).unwrap();
    assert!(!app.engine.is_dirty() && app.engine.needs_recovery_copy());
    app
}

#[test]
fn discarding_edits_after_a_scoped_save_keeps_only_the_existing_checkpoint() {
    let _one = one_at_a_time();
    for by_command in [false, true] {
        for end in ["session.close", "app.quit"] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("Autosave");
            let mut app = recovered_with_scoped_save(&root, &dir.path().join("New/Song.scraft"), by_command);
            app.run("track.new", json!({"name": "Discard me"})).unwrap();
            assert!(app.engine.is_dirty());
            app.run(end, json!({"replace": true})).unwrap();
            app.close_autosave();
            let mut restarted = launch(&root);
            assert_eq!(restarted.leftovers.len(), 1, "{end}, by_command={by_command}");
            let kept = restarted.leftovers.remove(0);
            assert_eq!(kept.number(), 1, "discard must not write a new checkpoint");
            restarted.recover(&kept);
            assert!(restarted.engine.session().track_by_name("Vocal").is_some());
            assert!(restarted.engine.session().track_by_name("Discard me").is_none());
        }
    }
}

#[test]
fn a_failed_recovery_leaves_the_previous_scoped_save_ready_for_confirmation() {
    let _one = one_at_a_time();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Autosave");
    let mut app = recovered_with_scoped_save(&root, &dir.path().join("New/Song.scraft"), false);
    let other = dir.path().join("Other");
    let mut second = launch(&other);
    second.run("track.new", json!({"name": "Drums"})).unwrap();
    second.close_autosave();
    let left = leftovers(&other).remove(0);
    // The claim must succeed. Invalidate the selected document only after the scan.
    let file = left.dir.join(format!("version-{:016}", left.number())).join("session.scraft");
    std::fs::write(file, b"broken").unwrap();
    app.recover(&left);
    assert!(app.leftovers.contains(&left));
    assert!(app.engine.session().track_by_name("Vocal").is_some());
    assert!(leftovers(&root).is_empty(), "the original writer must still hold the checkpoint");
    app.run("session.save", json!({})).unwrap();
    assert!(!app.engine.needs_recovery_copy());
    app.close_autosave();
    assert!(leftovers(&root).is_empty());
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

/// Two copies of SoundCraft started after a crash both offer the same work. What one of them
/// recovers or discards, the other no longer offers, and it goes on with the next one.
#[test]
fn work_another_copy_took_is_no_longer_offered() {
    let _one = one_at_a_time();
    let dir = folder("recovery-two-copies");
    let root = dir.join("Autosave");
    for name in ["Vocal", "Bass", "Drums"] {
        let mut crashed = launch(&root);
        crashed.run("track.new", json!({"name": name})).unwrap();
        crashed.close_autosave();
    }
    let mut other = launch(&root);
    let mut h = window(&root);
    h.run_steps(3);
    let offered = h.state().leftovers.clone();
    assert_eq!(offered.len(), 3);
    other.recover(&offered[0]);
    soundcraft_engine::autosave::discard(&offered[1]).unwrap();
    let before = h.state().ui.status.clone();
    h.run_steps(3);
    assert_eq!((h.state().leftovers.as_slice(), &h.state().ui.status), (&offered[2..], &before));
    h.get_by_label("Recover").click();
    h.run_steps(3);
    assert!(h.state().engine.is_dirty() && h.query_by_label("Recover").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A history of several versions stays on disk when it is recovered. Another copy that had it on offer stops offering
/// it all the same, and a later start offers it again.
#[test]
fn a_kept_history_another_copy_recovered_is_no_longer_offered() {
    let _one = one_at_a_time();
    let dir = folder("recovery-two-copies-history");
    let root = dir.join("Autosave");
    let mut crashed = launch(&root);
    let writer = soundcraft_engine::autosave::Autosaver::new(root.clone());
    for name in ["Vocal", "Bass"] {
        crashed.run("track.new", json!({"name": name})).unwrap();
        writer.write(crashed.engine.session_arc(), None, None);
        writer.flush().unwrap();
    }
    drop(writer);
    let mut other = launch(&root);
    let mut h = window(&root);
    h.run_steps(3);
    let left = h.state().leftovers[0].clone();
    assert_eq!(left.earlier().len(), 1);
    other.recover(&left);
    h.run_steps(3);
    assert!(h.state().leftovers.is_empty() && h.query_by_label("Recover").is_none());
    let later = leftovers(&root);
    assert_eq!(later, [left]);
    assert!(!later[0].gone(), "the recovery was before this start");
    soundcraft_engine::autosave::discard(&later[0]).unwrap();
    assert!(!later[0].dir.exists(), "all of it can still be deleted");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Work another copy is still recovering stays on offer, so it isn't lost when that copy crashes
/// halfway.
#[test]
fn work_another_copy_only_started_to_recover_is_still_offered() {
    let _one = one_at_a_time();
    let dir = folder("recovery-halfway");
    let root = dir.join("Autosave");
    let mut crashed = launch(&root);
    crashed.run("track.new", json!({"name": "Vocal"})).unwrap();
    crashed.close_autosave();
    let mut h = window(&root);
    h.run_steps(3);
    let left = h.state().leftovers[0].clone();
    let other = soundcraft_engine::autosave::claim(&left).unwrap();
    for button in ["Recover", "Delete all recovery versions"] {
        if button != "Recover" {
            h.get_by_label("Discard").click();
            h.run_steps(3);
        }
        h.state_mut().ui.status.clear();
        h.get_by_label(button).click();
        h.run_steps(3);
        assert!(h.state().ui.status.contains("Another SoundCraft") && !h.state().engine.is_dirty(), "{button}");
        assert_eq!(h.state().leftovers, std::slice::from_ref(&left), "{button}");
    }
    // A crash lets go of the work and leaves it as it was.
    drop(other);
    h.get_by_label("Recover").click();
    h.run_steps(3);
    assert!(h.state().engine.session().track_by_name("Vocal").is_some() && h.state().leftovers.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Discard is pressed while the window still shows the first session, which another copy just recovered.
#[test]
fn discard_deletes_only_the_work_it_was_clicked_on() {
    let _one = one_at_a_time();
    let dir = folder("recovery-discard-swapped");
    let root = dir.join("Autosave");
    for name in ["Vocal", "Bass"] {
        let mut crashed = launch(&root);
        crashed.run("track.new", json!({"name": name})).unwrap();
        crashed.close_autosave();
    }
    let mut other = launch(&root);
    let mut h = window(&root);
    h.run_steps(3);
    let offered = h.state().leftovers.clone();
    let pos = h.get_by_label("Discard").rect().center();
    h.hover_at(pos);
    h.run_steps(3);
    other.recover(&offered[0]);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
    }
    h.run_steps(1);
    assert!(h.query_by_label("Delete all recovery versions").is_none(), "the click asked about work the window never showed");
    assert!(offered[1].dir.join("session.scraft").is_file(), "work the window never showed was deleted");
    let _ = std::fs::remove_dir_all(&dir);
}

/// What `docs/mcp.md` says: until the recovered work is saved, replacing it keeps its autosave. So does
/// quitting.
#[test]
fn work_recovered_by_a_command_in_the_window_can_be_recovered_again() {
    let _one = one_at_a_time();
    let dir = folder("recovery-again");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    drop(first);
    for end in ["session.new", "app.quit"] {
        let mut app = launch(&root);
        app.engine.recovery.folder = Some(root.clone());
        app.engine.recovery.keeper = soundcraft_engine::recovery::Keeper::Window;
        let left = leftovers(&root);
        let opened = app.run("session.recovery.open", json!({"dir": left[0].dir})).unwrap();
        assert!(opened["removed"] == true && app.engine.is_dirty(), "{opened}");
        app.run(end, json!({"replace": true})).unwrap();
        app.close_autosave();
        drop(app);
        assert_eq!(leftovers(&root).len(), 1, "{end}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The autosave of recovered work is its only copy, so a script's quit keeps it even when told to
/// discard, and the reply says so.
#[test]
fn the_reply_to_a_quit_counts_work_a_command_recovered() {
    let _one = one_at_a_time();
    let dir = folder("recovery-script-quit-recovered");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    drop(first);
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = launch(&root).with_control(rx);
    app.engine.recovery.folder = Some(root.clone());
    app.engine.recovery.keeper = soundcraft_engine::recovery::Keeper::Window;
    app.run("session.recovery.open", json!({"dir": leftovers(&root)[0].dir})).unwrap();
    let (request, reply) = ControlRequest::new("app.quit", json!({"discard": true}));
    tx.send(request).unwrap();
    soundcraft_ui_egui::control::drain(&mut app, &egui::Context::default());
    app.close_autosave();
    drop(app);
    assert_eq!(leftovers(&root).len(), 1);
    assert_eq!(reply.recv().unwrap()["result"]["unsaved_work_kept"], true);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The recovery folder can hold the only copy of a recording. While that can't be read, Recover opens
/// the rest and leaves the folder, so the recording can be recovered later.
#[test]
fn recovering_keeps_a_folder_whose_audio_could_not_be_read() {
    let _one = one_at_a_time();
    let dir = folder("recovery-unread");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.engine = soundcraft_engine::demo::demo_engine();
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    drop(first);
    let left = leftovers(&root).remove(0);
    let audio = std::fs::read_dir(left.dir.join("Audio Files")).unwrap().flatten().next().unwrap().path();
    // A folder in its place stands for a file that can't be read just now, also for an administrator.
    let away = dir.join("away.wav");
    std::fs::rename(&audio, &away).unwrap();
    std::fs::create_dir(&audio).unwrap();
    let mut app = launch(&root);
    app.recover(&left);
    assert!(app.engine.session().track_by_name("Vocal").is_some());
    assert!(left.dir.is_dir(), "the only copy was deleted: {}", app.ui.status);
    drop(app);
    std::fs::remove_dir(&audio).unwrap();
    std::fs::rename(&away, &audio).unwrap();
    let mut app = launch(&root);
    app.recover(&left);
    assert!(!app.ui.status.contains("missing"), "{}", app.ui.status);
    assert!(!left.dir.exists(), "all of it is in the new autosave now");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A second offer, "Other": a copy of the first one's folder, as work that is gone is not offered.
fn offer_another(h: &mut Harness<'_, SoundApp>, dir: &Path) {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let to = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &to);
            } else {
                std::fs::copy(entry.path(), to).unwrap();
            }
        }
    }
    let mut second = h.state().leftovers[0].clone();
    second.name = "Other".into();
    second.dir = dir.join("Other");
    copy(&h.state().leftovers[0].dir, &second.dir);
    h.state_mut().leftovers.push(second);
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
    offer_another(&mut h, &dir);
    let enter = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
    h.event(enter.clone());
    h.run_steps(3);
    assert_eq!(h.state().leftovers.len(), 1, "Enter answers the question it was pressed for");
    for _ in 0..4 {
        h.event(enter.clone());
        h.run_steps(1);
    }
    assert_eq!(h.state().leftovers.len(), 1, "its repeats don't answer the next one");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The confirmation's button takes the place and the focus of Discard: the repeats of the key held there don't press it.
#[test]
fn a_key_held_on_discard_deletes_nothing() {
    let _one = one_at_a_time();
    for key in [egui::Key::Enter, egui::Key::Space] {
        let (dir, root, mut h) = launch_with_a_leftover("recovery-held-discard");
        // Desktop windows send every held press with `repeat: false`; only a press after a release is fresh.
        let key_event = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
        h.get_by_label("Discard").focus();
        h.run_steps(2);
        h.event(key_event(true));
        h.run_steps(3);
        assert!(h.get_by_label("Delete all recovery versions").is_focused(), "{key:?} asks");
        for _ in 0..4 {
            h.event(key_event(true));
            h.run_steps(1);
        }
        assert_eq!(leftovers(&root).len(), 1, "a held {key:?} deletes nothing");
        h.event(key_event(false));
        h.run_steps(1);
        h.event(key_event(true));
        h.run_steps(3);
        assert!(leftovers(&root).is_empty(), "a second {key:?} answers");
        let _ = std::fs::remove_dir_all(&dir);
    }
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
    offer_another(&mut h, &dir);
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
    offer_another(&mut h, &dir);
    h.state_mut().engine.transport.recording = true;
    h.run_steps(2);
    h.get_by_label("Discard").click();
    h.run_steps(3);
    h.get_by_label("Delete all recovery versions").click();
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

/// A script can turn plugins on while the question after a crash during playback is up. One of them leaves the others off;
/// all of them answer the question, so the waiting session opens and no button that says "Off" is left.
#[test]
fn plugins_turned_on_over_the_control_port_while_the_question_is_up() {
    use soundcraft_dsp::plugin_activity::{all_held, hold_all};
    let _one = one_at_a_time();
    clap_fixture::fixture_dir();
    let dir = folder("recovery-question-script");
    let song = dir.join("Night Drive.scraft");
    let mut first = launch(&dir.join("Autosave"));
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.run("track.new", json!({"kind": "instrument", "name": "Keys"})).unwrap();
    first.engine.session_mut().tracks[0].mixer.inserts[0] = Some(soundcraft_model::Insert::new("clap:org.soundcraft.test.gain"));
    first.engine.session_mut().tracks[1].instrument = Some(soundcraft_model::Insert::new("clap:org.soundcraft.test.synth"));
    first.run("session.save_as", json!({"path": song})).unwrap();
    drop(first);
    hold_all();
    let mut h = window(&dir.join("Autosave"));
    h.state_mut().playback_crash = Some("Night Drive".to_owned());
    soundcraft_ui_egui::dialogs::open_path(h.state_mut(), &song);
    h.run_steps(3);

    let one = h.state_mut().run("plugins.load_again", json!({"plugin": "Fixture Synth", "format": "CLAP"})).unwrap();
    h.run_steps(3);
    assert!(one.get("all").is_none() && all_held(), "the empty session says nothing about the others: {one}");
    assert!(h.query_by_label("Open With Plugins Off").is_some() && h.state().engine.path.is_none(), "still a question");

    h.state_mut().run("plugins.load_again", json!({})).unwrap();
    h.run_steps(4);
    assert!(h.query_by_label("Open With Plugins Off").is_none() && !all_held());
    assert!(h.state().engine.path.is_some() && h.state().engine.switched_off_plugins().is_empty());
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A track heard by its frozen render runs no audio through its plugins, so they aren't put on record.
#[test]
fn a_frozen_tracks_plugins_are_not_on_record_while_it_plays() {
    use soundcraft_dsp::plugin_activity::{finish, start};
    use soundcraft_model::{Clip, Insert, SourceAudio, SourceId};
    let _one = one_at_a_time();
    clap_fixture::fixture_dir();
    let dir = folder("recovery-frozen");
    let notes = dir.join("notes");
    let player = soundcraft_playback::Player::new(soundcraft_engine::Engine::default().session_arc());
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), Some(player), Services::default());
    app.run("track.new", json!({"name": "Vocal"})).unwrap();
    let s = app.engine.session_mut();
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 96_000]] };
    s.pool.insert(SourceId(77), std::sync::Arc::new(SourceAudio::new(audio)));
    let clip = Clip::audio(s.new_clip_id(), "dc", SourceId(77), 0, 0, 96_000);
    s.tracks[0].playlist_mut().unwrap().clips.push(clip);
    s.tracks[0].mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.gain"));
    let ctx = egui::Context::default();
    start(&notes).unwrap();
    for frozen in [true, false] {
        app.run("track.freeze", json!({"tracks": ["Vocal"], "value": frozen})).unwrap();
        app.logic(&ctx);
        app.run("transport.play", json!({})).unwrap();
        app.logic(&ctx);
        assert!(app.is_playing());
        let noted = std::fs::read_dir(&notes).unwrap().flatten().any(|f| f.metadata().unwrap().len() > 0);
        assert_eq!(noted, !frozen, "frozen {frozen}");
        app.run("transport.stop", json!({})).unwrap();
        app.logic(&ctx);
    }
    finish();
    drop(app);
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
    // A Commit that takes longer goes on in the background, with the new track made some frames later.
    app.work.wait = std::time::Duration::from_secs(60);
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
    let started = std::time::Instant::now();
    while h.state().work.busy() {
        h.step();
        assert!(started.elapsed() < std::time::Duration::from_secs(60), "{}", h.state().ui.status);
    }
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

/// A plugin let go again while a bounce runs stays out of that file, as its message says: not in only the second pass
/// of a normalized one, whose level the first pass measured without it.
#[test]
fn a_plugin_let_go_during_a_bounce_stays_out_of_all_of_it() {
    use soundcraft_dsp::plugin_activity::{Action, Note, hold, release};
    use soundcraft_model::{AutoParam, Clip, Insert, SourceAudio, SourceId};
    let _one = one_at_a_time();
    clap_fixture::fixture_dir();
    let dir = folder("recovery-let-go");
    let mut e = soundcraft_engine::Engine::default();
    e.execute("track.new", &json!({"name": "Vocal"})).unwrap();
    let s = e.session_mut();
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 48_000]] };
    s.pool.insert(SourceId(77), std::sync::Arc::new(SourceAudio::new(audio)));
    let clip = s.new_clip_id();
    s.tracks[0].playlist_mut().unwrap().clips.push(Clip::audio(clip, "dc", SourceId(77), 0, 0, 48_000));
    let bounce = |e: &soundcraft_engine::Engine, normalize: bool, passes_first: f32| {
        hold(&[Note { plugin: "Fixture Mono In".into(), format: "CLAP".into(), action: Action::Load }]);
        let params = json!({"path": dir.join("Mix.wav"), "end": 48_000, "bit_depth": "32f", "normalize": normalize, "replace": true});
        let mut job = soundcraft_engine::cmd::bounce_job(e, &params).unwrap();
        while job.progress() < passes_first {
            assert!(job.step(|| false).unwrap().is_none());
        }
        assert!(release("CLAP", "Fixture Mono In"));
        loop {
            if let Some(done) = job.step(|| true).unwrap() {
                break done;
            }
        }
    };
    let without = [false, true].map(|normalize| bounce(&e, normalize, 0.0).peak_db);
    // Four times louder through the plugin.
    let s = e.session_mut();
    s.tracks[0].mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.mono_in"));
    s.tracks[0].lane_mut(&AutoParam::Plugin { slot: 0, param: "7".into() }).set_point(0, 4.0);
    for (normalize, passes_first) in [(false, 0.0), (true, 0.0), (true, 0.5)] {
        let done = bounce(&e, normalize, passes_first);
        assert!(done.left_out.contains("Fixture Mono In"), "normalize {normalize}, let go at {passes_first}");
        let louder = done.peak_db - without[usize::from(normalize)];
        assert!(louder.abs() < 0.1, "normalize {normalize}, let go at {passes_first}: {louder} dB louder");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Stems render one after another, over many frames: a plugin let go again between two of them is in none, so they still
/// fit together, and the answer names it.
#[test]
fn a_plugin_let_go_between_two_stems_stays_out_of_all_of_them() {
    use soundcraft_dsp::plugin_activity::{Action, Note, hold, release};
    use soundcraft_model::{AutoParam, Clip, Insert, SourceAudio, SourceId};
    let _one = one_at_a_time();
    clap_fixture::fixture_dir();
    let dir = folder("recovery-stems-let-go");
    let mut e = soundcraft_engine::Engine::default();
    let s = e.session_mut();
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 4_800]] };
    s.pool.insert(SourceId(77), std::sync::Arc::new(SourceAudio::new(audio)));
    for name in ["One", "Two"] {
        let id = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some(name));
        let clip = Clip::audio(s.new_clip_id(), "dc", SourceId(77), 0, 0, 4_800);
        let t = s.track_mut(id).unwrap();
        t.playlist_mut().unwrap().clips.push(clip);
        // Four times louder through the plugin.
        t.mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.mono_in"));
        t.lane_mut(&AutoParam::Plugin { slot: 0, param: "7".into() }).set_point(0, 4.0);
    }
    hold(&[Note { plugin: "Fixture Mono In".into(), format: "CLAP".into(), action: Action::Load }]);
    let mut stems = soundcraft_engine::cmd::stems_job(&e, &json!({"dir": dir, "end": 4_800, "bit_depth": "32f"})).unwrap();
    let mut peaks = Vec::new();
    while let Some(job) = stems.next_stem().unwrap() {
        let path = job.path().to_path_buf();
        let done = job.run().unwrap();
        peaks.push(done.peak_db);
        assert!(done.left_out.contains("Fixture Mono In"), "{}", path.display());
        stems.finish_stem(path, done);
        if peaks.len() == 1 {
            assert!(release("CLAP", "Fixture Mono In"));
        }
    }
    assert_eq!(peaks.len(), 2);
    assert!((peaks[0] - peaks[1]).abs() < 0.1, "{peaks:?}");
    assert_eq!(stems.reply()["left_out"], json!(["Fixture Mono In"]));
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
        let take = io::Take { track: first.engine.session().tracks[0].id, path: path.clone(), channels: 1, bus: false, input_offset: 0 };
        std::fs::write(&path, [io::take_header(&path, 48_000, 1, 480).unwrap(), vec![0; 1_920]].concat()).unwrap();
        let plan = io::Recording {
            start: 1_000,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![take],
            new_playlists: false,
            placed: Vec::new(),
        };
        let writer = autosave::Autosaver::new(root.clone());
        // Save As moved the session while this take was recording.
        let moved = dir.join(case).join("Moved/Song.scraft").display().to_string();
        writer.write(first.engine.session_arc(), Some(moved), Some(plan));
        writer.flush().unwrap();
        drop(writer);
        let left = leftovers(&root).remove(0);
        // The list remembers the original recording folder across Save As,
        // even when the writer only publishes the last of the two edits.
        let folders = json!([path.parent().unwrap(), dir.join(case).join("Moved/Audio Files")]);
        std::fs::write(left.dir.join("take-folders.json"), folders.to_string()).unwrap();
        let note = left.dir.join(format!("version-{:016}", left.number())).join("recording.json");
        let whole = std::fs::read(&note).unwrap();
        std::fs::write(&note, damage).unwrap();
        let mut next = launch(&root);
        let offered = next.leftovers[0].clone();
        next.recover(&offered);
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

#[test]
fn earlier_version_opens_as_a_copy_and_keeps_newer_work() {
    let _one = one_at_a_time();
    struct Clean(PathBuf);
    impl Drop for Clean {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let guard = Clean(soundcraft_engine::autosave::create_unique_folder(&std::env::temp_dir(), "recover-earlier-version").unwrap());
    let dir = &guard.0;
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.run("session.save_as", json!({"path":dir.join("song.scraft")})).unwrap();
    let writer = soundcraft_engine::autosave::Autosaver::new(root.clone());
    for name in ["Vocal", "Bass"] {
        first.run("track.new", json!({"name":name})).unwrap();
        writer.write(first.engine.session_arc(), first.engine.path.clone(), None);
        writer.flush().unwrap();
    }
    drop(writer);
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            launch(&root),
        );
    h.run_steps(3);
    h.get_by_label("Earlier versions").click();
    h.run_steps(5);
    let version = h.get_by_label_contains("Open version 1");
    let label = version.accesskit_node().label().unwrap();
    assert!(label.contains("ago") && !label.contains("seconds"), "{label}");
    // Another window has the folder. A failed attempt must leave both
    // versions in the same offer so either one can be tried again.
    let offered = h.state().leftovers.clone();
    let held = soundcraft_engine::autosave::claim(&offered[0]).unwrap();
    version.click();
    h.run_steps(3);
    assert_eq!(h.state().ui.status, format!("Another SoundCraft is using “{}” right now.", offered[0].name));
    assert_eq!(h.state().leftovers, offered);
    drop(held);
    h.get_by_label_contains("Open version 1").click();
    h.run_steps(3);
    assert!(h.state().leftovers.is_empty());
    let engine = &h.state().engine;
    assert!(engine.session().track_by_name("Vocal").is_some());
    assert!(engine.session().track_by_name("Bass").is_none());
    assert!(engine.path.is_none());
    h.state_mut().run("session.save_as", json!({"path":dir.join("Earlier.scraft")})).unwrap();
    let latest = leftovers(&root).remove(0);
    let mut restored = soundcraft_engine::Engine::default();
    soundcraft_engine::autosave::recover(&mut restored, &latest).unwrap();
    assert!(restored.session().track_by_name("Bass").is_some());
}

#[cfg(any(unix, windows))]
#[test]
fn recovering_with_an_offline_media_folder_keeps_the_take_across_save_as() {
    use soundcraft_engine::{
        autosave::Autosaver,
        io::{Recording, Take, take_header, take_into},
    };
    let _one = one_at_a_time();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Autosave");
    let media = dir.path().join("Media");
    let away = dir.path().join("Disconnected");
    std::fs::create_dir(&media).unwrap();
    let mut first = launch(&root);
    first.run("track.new", json!({"name":"Voice","format":"mono"})).unwrap();
    let track = first.engine.session().tracks[0].id;
    let take = take_into(&media, Path::new("Voice_01.wav"));
    let samples = [0.25f32; 480];
    let header = take_header(&take, 48_000, 1, samples.len() as u64).unwrap();
    std::fs::write(&take, [header, samples.iter().flat_map(|v| v.to_le_bytes()).collect()].concat()).unwrap();
    let pending = Recording {
        start: 0,
        pass: None,
        punch: None,
        placement_offset: 0,
        record_offset: 0,
        rate: 48_000,
        takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
        new_playlists: false,
        placed: Vec::new(),
    };
    let writer = Autosaver::new(root.clone());
    writer.write(first.engine.session_arc(), None, Some(pending));
    writer.flush().unwrap();
    drop(writer);
    let mut next = launch(&root);
    next.run("media.configure", json!({"enabled":true, "folders":[media]})).unwrap();
    let left = next.leftovers[0].clone();
    std::fs::rename(&media, &away).unwrap();
    next.recover(&left);
    assert!(next.engine.session().track(track).unwrap().clips().is_empty());
    assert!(next.ui.status.contains("reconnect"), "{}", next.ui.status);
    next.run("session.save_as", json!({"path":dir.path().join("Partial.scraft")})).unwrap();
    drop(next);

    std::fs::rename(&away, &media).unwrap();
    let mut retry = launch(&root);
    retry.run("media.configure", json!({"enabled":true, "folders":[media]})).unwrap();
    let pending = retry.leftovers.iter().find(|saved| saved.dir == left.dir && saved.recording).unwrap().clone();
    retry.recover(&pending);
    let clips = retry.engine.session().track(track).unwrap().clips();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0].length, samples.len() as i64);
    assert!(!pending.dir.exists(), "a complete replacement now holds the take");
}

#[test]
fn tab_returns_to_recovery_after_work_begins() {
    let _one = one_at_a_time();
    for key in [egui::Key::Space, egui::Key::Enter] {
        let (dir, _, mut h) = launch_with_a_leftover("recovery-tab-return");
        h.state_mut().run("track.new", json!({"name":"Drums"})).unwrap();
        h.run_steps(3);
        assert!(!h.get_by_label("Recover").is_focused());
        // Follow the real focus chain from the session into the floating window.
        for _ in 0..400 {
            h.key_press(egui::Key::Tab);
            h.run_steps(2);
            if h.get_by_label("Recover").is_focused() {
                break;
            }
        }
        assert!(h.get_by_label("Recover").is_focused(), "Tab can return to Recover");
        assert_eq!(track_names(&h), ["Drums"]);
        h.key_press(key);
        h.run_steps(4);
        assert_eq!(track_names(&h), ["Vocal"], "{key:?} answers the focused question");
        assert!(h.state().leftovers.is_empty());
        drop(h);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn the_delete_confirmation_leaves_session_keys_alone_after_work_begins() {
    let _one = one_at_a_time();
    for label in ["Delete all recovery versions", "Cancel", "Later"] {
        let (dir, root, mut h) = launch_with_a_leftover("recovery-confirm");
        h.get_by_label("Discard").click();
        h.run_steps(3);
        // Give the button focus before editing. Starting work must release it.
        h.get_by_label(label).focus();
        h.run_steps(2);
        assert!(h.get_by_label(label).is_focused());
        h.state_mut().run("track.new", json!({"name":"Drums"})).unwrap();
        h.run_steps(2);
        assert!(!h.get_by_label(label).is_focused(), "{label} kept focus");
        for key in [egui::Key::Space, egui::Key::Enter] {
            h.key_press(key);
            h.run_steps(2);
            assert!(h.query_by_label("Delete all recovery versions").is_some(), "{label} answered on {key:?}");
            assert_eq!(track_names(&h), ["Drums"]);
            assert!(!leftovers(&root).is_empty());
            if h.state().dialogs.open.is_some() {
                h.key_press(egui::Key::Escape);
                h.run_steps(3);
            }
        }
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        h.get_by_label("Later").click();
        h.run_steps(3);
        assert!(h.state().leftovers.is_empty() && !leftovers(&root).is_empty());
        drop(h);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A recovered take that was recorded over an edit-locked clip is held, not placed: the status says so, and the
/// window asks whether to place it.
#[test]
fn a_recovered_take_held_over_an_edit_locked_clip_is_asked_about() {
    use soundcraft_engine::{autosave::Autosaver, io};
    let _one = one_at_a_time();
    let dir = folder("recovery-locked-take");
    let root = dir.join("Autosave");
    let mut e = soundcraft_engine::Engine::default();
    let new = e.execute("track.new", &json!({"name": "Vocal", "format": "mono"})).unwrap();
    let track = soundcraft_model::TrackId(new["tracks"][0].as_u64().unwrap());
    let takes = root.join(io::sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    let wav = |name: &str, frames: usize| {
        let path = takes.join(name);
        let mut bytes = craft_audio::wav_float_header(48_000, 1, frames as u64).unwrap();
        bytes.resize(bytes.len() + frames * 4, 0);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let clip = io::add_recording(&mut e, 0, vec![(track, wav("Base_01.wav", 9_600))], None)[0];
    e.execute("clip.edit_lock", &json!({"clips": [clip.0]})).unwrap();
    let take = io::Take { track, path: wav("Vocal_01.wav", 2_400), channels: 1, bus: false, input_offset: 0 };
    let plan = io::Recording {
        start: 2_400,
        pass: None,
        punch: None,
        placement_offset: 0,
        record_offset: 0,
        rate: 48_000,
        takes: vec![take],
        new_playlists: false,
        placed: Vec::new(),
    };
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan));
    drop(w);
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
    h.run_steps(5);
    let app = h.state();
    assert_eq!(app.engine.session().track(track).unwrap().clips().len(), 1, "the locked clip stays whole");
    assert!(app.ui.status.starts_with("Recovered") && app.ui.status.contains("1 take(s) not placed"), "{}", app.ui.status);
    assert_eq!(app.dialogs.open_name(), Some("place_takes"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recovery_prompt_session_line_can_be_selected_and_copied() {
    let _one = one_at_a_time();
    let (dir, _, mut h) = launch_with_a_leftover("recovery-copy");
    let rect = h.get_by_label_contains("“Song” has").rect();
    let start = egui::pos2(rect.left() + 1.0, rect.center().y);
    let end = egui::pos2((start.x + 80.0).min(rect.right() - 1.0), rect.center().y);
    h.event(egui::Event::PointerMoved(start));
    h.event(egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    h.event(egui::Event::PointerMoved(end));
    h.step();
    h.event(egui::Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.step();
    h.event(egui::Event::Copy);
    h.step();
    let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(text) => Some(text.as_str()),
        _ => None,
    });
    assert!(copied.is_some_and(|t| t.contains("Song")), "recovery prompt should copy session name, got {copied:?}");
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}
