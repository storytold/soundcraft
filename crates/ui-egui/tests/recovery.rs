//! Unsaved work outlives a crash or an exit without Quit and is offered at the next launch.
use egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};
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

/// The audio in the only autosave folder under `root`.
fn copied_audio(root: &Path) -> Vec<PathBuf> {
    let folders = std::fs::read_dir(root).into_iter().flatten().flatten().map(|d| d.path().join("Audio Files"));
    folders.flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten().map(|f| f.path())).collect()
}

#[test]
fn recovering_keeps_audio_it_could_not_load() {
    let _one = one_at_a_time();
    for case in ["loaded", "moved", "damaged"] {
        let dir = folder(&format!("recovery-audio-{case}"));
        let mut root = dir.join("Autosave");
        let mut first = launch(&root);
        first.engine = soundcraft_engine::demo::demo_engine();
        first.run("track.new", json!({"name": "Vocal"})).unwrap();
        first.close_autosave();
        drop(first);
        let mut audio = copied_audio(&root);
        assert!(!audio.is_empty());
        match case {
            // One file whose header went bad: its samples are all still there.
            "damaged" => {
                audio.truncate(1);
                let mut bytes = std::fs::read(&audio[0]).unwrap();
                bytes[..4].fill(0);
                std::fs::write(&audio[0], bytes).unwrap();
            }
            // A portable install on a drive that comes back under another letter or mount point.
            "moved" => {
                let now = dir.join("Other drive");
                std::fs::rename(&root, &now).unwrap();
                root = now;
                audio = copied_audio(&root);
            }
            _ => {}
        }

        let mut next = launch(&root);
        let left = next.leftovers[0].clone();
        next.recover(&left);
        let s = next.engine.session();
        assert!(s.track_by_name("Vocal").is_some());
        let unloaded = s.sources.iter().filter(|src| s.pool.get(src.id).is_none()).count();
        assert_eq!((unloaded > 0, next.ui.status.contains("missing")), (case != "loaded", case != "loaded"), "{case}: {}", next.ui.status);
        assert_eq!(audio.iter().all(|f| f.exists()), case != "loaded", "{case}: after recovering");

        // Saved elsewhere and started again, the project still names that audio.
        next.run("session.save_as", json!({"path": dir.join("Song.scraft")})).unwrap();
        next.close_autosave();
        drop(next);
        assert!(leftovers(&root).is_empty(), "{case}: recovered work is not offered again");
        assert_eq!(audio.iter().all(|f| f.exists()), case != "loaded", "{case}: at the next launch");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_window_still_offering_a_recovery_cannot_discard_audio_another_window_kept() {
    let _one = one_at_a_time();
    let dir = folder("recovery-two-windows");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.engine = soundcraft_engine::demo::demo_engine();
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    drop(first);
    let audio = copied_audio(&root).remove(0);
    std::fs::write(&audio, b"damaged").unwrap();

    let (mut recovering, offering) = (launch(&root), launch(&root));
    let left = recovering.leftovers[0].clone();
    recovering.recover(&left);
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            offering,
        );
    h.run_steps(3);
    h.get_by_label("Discard").click();
    h.run_steps(3);
    assert!(h.state().leftovers.is_empty(), "the offer is answered");
    assert!(audio.exists());
    assert!(h.state().ui.status.contains("wasn't discarded"), "{}", h.state().ui.status);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_window_still_offering_a_recovery_cannot_recover_it_again() {
    let _one = one_at_a_time();
    let dir = folder("recovery-twice");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.engine = soundcraft_engine::demo::demo_engine();
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    drop(first);
    std::fs::write(copied_audio(&root).remove(0), b"damaged").unwrap();

    let (mut recovering, mut offering) = (launch(&root), launch(&root));
    offering.run("track.new", json!({"name": "Mine"})).unwrap();
    let left = recovering.leftovers[0].clone();
    recovering.recover(&left);
    offering.recover(&left);
    assert!(offering.ui.status.contains("Couldn't recover"), "{}", offering.ui.status);
    let s = offering.engine.session();
    assert!(s.track_by_name("Mine").is_some() && s.track_by_name("Vocal").is_none(), "the open session stays");
    let _ = std::fs::remove_dir_all(&dir);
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
    assert_eq!(told["plugins"], json!([{"plugin": "Bad Reverb", "format": "VST3", "action": "open_window"}]), "still told to automation");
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
