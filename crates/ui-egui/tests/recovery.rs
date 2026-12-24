//! Unsaved work outlives a crash or an exit without Quit and is offered at the next launch.
use egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_engine::autosave::leftovers;
use soundcraft_ui_egui::{Services, SoundApp};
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
    assert!(soundcraft_engine::autosave::discard(&offered[1]));
    let before = h.state().ui.status.clone();
    h.run_steps(3);
    assert_eq!((h.state().leftovers.as_slice(), &h.state().ui.status), (&offered[2..], &before));
    h.get_by_label("Recover").click();
    h.run_steps(3);
    assert!(h.state().engine.is_dirty() && h.query_by_label("Recover").is_none());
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
    for button in ["Recover", "Discard"] {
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
    assert!(offered[1].dir.join("session.scraft").is_file(), "work the window never showed was deleted");
    let _ = std::fs::remove_dir_all(&dir);
}
