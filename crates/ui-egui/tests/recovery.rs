//! Unsaved work outlives a crash or an exit without Quit and is offered at the next launch.
use egui::vec2;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_engine::autosave::leftovers;
use soundcraft_ui_egui::{ControlRequest, Services, SoundApp};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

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
        next.run(end, json!({})).unwrap();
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
    version.click();
    h.run_steps(3);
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
    let pending = Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path: take, channels: 1 }] };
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
