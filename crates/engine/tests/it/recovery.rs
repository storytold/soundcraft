//! Autosave and recovery with no window: `recovery::keep_changes` and `session.recovery.*`.

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::autosave::{self, AGENT_FOLDER, Autosaver, leftovers};
use soundcraft_engine::file_access::{AutomationRoots, confine};
use soundcraft_engine::recovery::{self, Keeper};
use std::path::{Path, PathBuf};

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("soundcraft-headless-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An engine that autosaves under `root`, as `soundcraft-cli mcp` runs one.
fn session(root: &Path) -> Engine {
    let mut e = Engine::default();
    e.recovery.folder = Some(root.to_path_buf());
    e.recovery.keeper = Keeper::Commands;
    e
}

/// A command, and what follows every command.
fn run(e: &mut Engine, id: &str, params: Value) -> Value {
    let v = e.execute(id, &params).unwrap_or_else(|err| panic!("{id}: {err}"));
    recovery::keep_changes(e);
    v
}

fn found(e: &mut Engine) -> Vec<Value> {
    run(e, "session.recovery.list", json!({}))["found"].as_array().unwrap().clone()
}

#[test]
fn a_session_that_ends_unsaved_is_recovered_with_its_audio() {
    let dir = folder("ends");
    let root = dir.join("Autosave");
    let mut e = session(&root);
    e.replace_session(soundcraft_engine::demo::demo_engine().session().clone());
    recovery::keep_changes(&mut e);
    run(&mut e, "track.new", json!({"name": "Vocal"}));
    let audio: Vec<_> = e.session().sources.iter().map(|s| e.session().pool.get(s.id).unwrap().buffer.channels.clone()).collect();
    assert!(!audio.is_empty() && found(&mut e).is_empty(), "work that is still open isn't offered");
    drop(e);

    let mut next = session(&root);
    let left = found(&mut next);
    assert_eq!(left.len(), 1);
    let opened = run(&mut next, "session.recovery.open", json!({"dir": left[0]["dir"]}));
    assert_eq!((&opened["missing"], &opened["removed"]), (&json!([]), &json!(true)), "{opened}");
    assert!(!Path::new(left[0]["dir"].as_str().unwrap()).exists());
    assert!(next.session().track_by_name("Vocal").is_some() && next.is_dirty());
    let song = dir.join("Song.scraft");
    run(&mut next, "session.save", json!({"path": song}));
    drop(next);
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0, "saved work leaves nothing to recover");

    let mut saved = Engine::default();
    assert_eq!(saved.execute("session.open", &json!({"path": song})).unwrap()["missing"], json!([]));
    let again: Vec<_> = saved.session().sources.iter().map(|s| saved.session().pool.get(s.id).unwrap().buffer.channels.clone()).collect();
    assert!(audio == again, "the audio is what it was");
    let _ = std::fs::remove_dir_all(&dir);
}

fn recovered_vocal(root: &Path) -> (Engine, PathBuf) {
    let mut before = session(root);
    run(&mut before, "track.new", json!({"name": "Vocal"}));
    drop(before);
    let mut e = session(root);
    let left = found(&mut e);
    let opened = run(&mut e, "session.recovery.open", json!({"dir": left[0]["dir"]}));
    assert_eq!(opened["removed"], true);
    let active = std::fs::read_dir(root).unwrap().next().unwrap().unwrap().path();
    (e, active)
}

fn check_saved_vocal(song: &Path) {
    let mut back = Engine::default();
    back.execute("session.open", &json!({"path": song})).unwrap();
    assert!(back.session().track_by_name("Vocal").is_some());
}

#[test]
fn recovered_work_can_be_saved_when_the_active_folder_is_gone_or_its_marker_cannot_be_written() {
    for gone in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let (mut e, active) = recovered_vocal(&root);
        let song = dir.path().join("New/Song.scraft");
        let dest = dir.path().canonicalize().unwrap().join("New");
        let key = blake3::hash(dest.as_os_str().as_encoded_bytes());
        let marker = active.join(format!("confirm-directory-{key}"));
        if gone {
            std::fs::remove_dir_all(&active).unwrap();
        } else {
            // Block creation of the marker even on Windows, without changing ACLs.
            std::fs::write(&marker, b"unrelated").unwrap();
        }
        let params = json!({"path": song});
        confine(Some(&AutomationRoots::local()), || {
            assert!(e.execute("session.save_as", &params).is_err());
        });
        assert!(e.is_dirty() && !dest.exists());
        let saved = run(&mut e, "session.save_as", params);
        assert!(saved["warning"].as_str().unwrap().contains("recovery folder"));
        assert!(!e.is_dirty() && e.needs_recovery_copy());
        check_saved_vocal(&song);
        if !gone {
            assert_eq!(std::fs::read(&marker).unwrap(), b"unrelated");
            std::fs::remove_file(marker).unwrap();
        }
        run(&mut e, "session.save", json!({}));
        if !gone {
            assert!(!e.needs_recovery_copy());
        }
        drop(e);
        assert!(leftovers(&root).is_empty());
    }
}

#[cfg(unix)]
#[test]
fn recovered_work_can_be_saved_to_another_folder_when_the_autosave_is_read_only() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Autosave");
    let (mut e, active) = recovered_vocal(&root);
    let original = active.metadata().unwrap().permissions();
    std::fs::set_permissions(&active, std::fs::Permissions::from_mode(0o555)).unwrap();
    let song = dir.path().join("New/Song.scraft");
    let saved = e.execute("session.save_as", &json!({"path": song}));
    std::fs::set_permissions(&active, original).unwrap();
    saved.unwrap();
    assert!(!e.is_dirty());
    check_saved_vocal(&song);
    run(&mut e, "session.save", json!({}));
    drop(e);
    assert!(leftovers(&root).is_empty());
}

#[test]
fn scoped_save_keeps_the_replacement_until_an_unscoped_save_confirms_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Autosave");
    let (mut e, _) = recovered_vocal(&root);
    let song = dir.path().join("New/Song.scraft");
    confine(Some(&AutomationRoots::local()), || {
        run(&mut e, "session.save_as", json!({"path":song}));
    });
    assert!(!e.is_dirty() && e.needs_recovery_copy());
    drop(e);
    let mut e = session(&root);
    let left = found(&mut e);
    assert_eq!(left.len(), 1);
    let opened = run(&mut e, "session.recovery.open", json!({"dir":left[0]["dir"]}));
    assert_eq!(opened["removed"], false);
    assert!(e.session().track_by_name("Vocal").is_some());
    run(&mut e, "session.save_as", json!({"path":song,"replace":true}));
    drop(e);
    assert!(leftovers(&root).is_empty());
}

#[test]
fn opening_a_second_recovery_keeps_the_first_after_a_scoped_save() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Autosave");
    let (mut e, _) = recovered_vocal(&root);
    confine(Some(&AutomationRoots::local()), || {
        run(&mut e, "session.save_as", json!({"path": dir.path().join("Song.scraft")}));
    });
    assert!(!e.is_dirty() && e.needs_recovery_copy());

    let mut other = session(&root);
    run(&mut other, "track.new", json!({"name": "Drums"}));
    drop(other);
    let drums = found(&mut e);
    assert_eq!(drums.len(), 1);
    run(&mut e, "session.recovery.open", json!({"dir": drums[0]["dir"]}));
    assert!(e.session().track_by_name("Drums").is_some());

    let mut next = session(&root);
    let vocal = found(&mut next);
    assert_eq!(vocal.len(), 1);
    run(&mut next, "session.recovery.open", json!({"dir": vocal[0]["dir"]}));
    assert!(next.session().track_by_name("Vocal").is_some());
}

#[test]
fn a_replaced_session_leaves_nothing_and_the_new_one_is_autosaved() {
    let dir = folder("replaced");
    let mut e = session(&dir);
    run(&mut e, "track.new", json!({"name": "Old"}));
    run(&mut e, "session.new", json!({"name": "Second", "replace": true}));
    run(&mut e, "track.new", json!({"name": "New"}));
    drop(e);
    let left = leftovers(&dir);
    assert_eq!(left.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Second"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recovered_work_can_be_recovered_again_until_it_is_saved() {
    let dir = folder("again");
    let root = dir.join("Autosave");
    let mut e = session(&root);
    run(&mut e, "track.new", json!({"name": "Vocal"}));
    drop(e);
    let mut e = session(&root);
    let left = found(&mut e)[0]["dir"].clone();
    run(&mut e, "session.recovery.open", json!({"dir": left}));
    run(&mut e, "track.new", json!({"name": "Drums"}));
    run(&mut e, "session.new", json!({"replace": true}));
    let left = found(&mut e);
    assert_eq!(left.len(), 1);
    run(&mut e, "session.recovery.open", json!({"dir": left[0]["dir"]}));
    assert!(["Vocal", "Drums"].iter().all(|name| e.session().track_by_name(name).is_some()));
    run(&mut e, "session.save", json!({"path": dir.join("Song.scraft")}));
    run(&mut e, "track.new", json!({"name": "Bass"}));
    run(&mut e, "session.new", json!({"replace": true}));
    assert!(found(&mut e).is_empty(), "the work is in its session file now");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recovering_never_drops_unsaved_changes_unasked() {
    let dir = folder("unasked");
    let mut first = session(&dir);
    run(&mut first, "track.new", json!({"name": "Vocal"}));
    drop(first);
    // No autosave of its own (`soundcraft-cli run`): the only copy left is the folder, so it stays.
    let mut e = session(&dir);
    e.recovery.keeper = Keeper::Nothing;
    run(&mut e, "track.new", json!({"name": "Drums"}));
    let left = found(&mut e)[0]["dir"].clone();
    let refused = e.execute("session.recovery.open", &json!({"dir": left})).unwrap_err().to_string();
    assert!(refused.contains("unsaved changes") && e.session().track_by_name("Drums").is_some(), "{refused}");
    let opened = run(&mut e, "session.recovery.open", json!({"dir": left, "replace": true}));
    assert!(opened["removed"] == false && e.session().track_by_name("Vocal").is_some(), "{opened}");
    assert_eq!(found(&mut e).len(), 1);
    // Only what the list gives is deleted.
    assert!(e.execute("session.recovery.discard", &json!({"dir": dir})).is_err() && dir.exists());
    run(&mut e, "session.recovery.discard", json!({"dir": left}));
    assert!(found(&mut e).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn listing_keeps_work_older_than_its_session_file() {
    let dir = folder("older");
    let song = dir.join("Song.scraft");
    let root = dir.join("Autosave");
    let mut e = session(&root);
    run(&mut e, "session.save", json!({"path": song}));
    run(&mut e, "track.new", json!({"name": "Vocal"}));
    drop(e);
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    std::fs::File::options().write(true).open(&song).unwrap().set_modified(later).unwrap();
    let mut next = session(&root);
    let left = found(&mut next);
    assert_eq!((left.len(), &left[0]["session_file_newer"]), (1, &json!(true)));
    let opened = run(&mut next, "session.recovery.open", json!({"dir": left[0]["dir"]}));
    assert!(opened["path"].is_null(), "saving it asks where, not over the newer file: {opened}");
    assert!(next.session().track_by_name("Vocal").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Automation folders can change during a session. The autosave in the old one goes once the new one has the work.
#[test]
fn the_autosave_in_the_old_folder_stays_until_the_new_one_has_the_work() {
    let dir = folder("moved");
    let (old, new) = (dir.join("Old"), dir.join("New"));
    // Which of the two tracks each autosave under a folder has.
    let kept = |root: &Path| -> Vec<[bool; 2]> {
        let sessions = std::fs::read_dir(root).into_iter().flatten().flatten().map(|d| d.path().join("session.scraft"));
        let sessions = sessions.filter_map(|file| std::fs::read(file).ok()).map(|bytes| serde_json::from_slice::<Value>(&bytes).unwrap());
        sessions.map(|s| ["Vocal", "Drums"].map(|name| s["tracks"].as_array().unwrap().iter().any(|t| t["name"] == name))).collect()
    };
    let mut e = session(&old);
    run(&mut e, "track.new", json!({"name": "Vocal"}));
    run(&mut e, "session.recovery.list", json!({}));
    assert_eq!(kept(&old), [[true, false]]);
    std::fs::write(&new, "a file where the folder should go").unwrap();
    e.recovery.folder = Some(new.clone());
    run(&mut e, "track.new", json!({"name": "Drums"}));
    run(&mut e, "session.recovery.list", json!({}));
    assert_eq!(kept(&old), [[true, false]], "nothing else holds the work");
    std::fs::remove_file(&new).unwrap();
    // The end of the session tries once more.
    drop(e);
    assert_eq!((kept(&old), kept(&new)), (vec![], vec![[true, true]]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failing_autosave_is_reported_until_it_works() {
    let dir = folder("failing");
    let root = dir.join("Autosave");
    std::fs::write(&root, "a file where the folder should go").unwrap();
    let mut e = session(&root);
    run(&mut e, "track.new", json!({"name": "Vocal"}));
    let listed = run(&mut e, "session.recovery.list", json!({}));
    assert!(listed["autosave_error"].is_string(), "{listed}");
    assert!(soundcraft_engine::inspect::session(&e, false)["autosave_error"].is_string());
    std::fs::remove_file(&root).unwrap();
    run(&mut e, "track.new", json!({"name": "Bass"}));
    // It is tried again with a later call, not with each one.
    let give_up = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while soundcraft_engine::inspect::session(&e, false)["autosave_error"].is_string() {
        assert!(std::time::Instant::now() < give_up);
        std::thread::sleep(std::time::Duration::from_millis(50));
        recovery::keep_changes(&mut e);
    }
    drop(e);
    assert_eq!(leftovers(&root).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The last edit's autosave failed and nothing was edited after: ending the session writes it.
#[test]
fn an_autosave_that_failed_is_written_when_the_session_ends() {
    let dir = folder("last-edit");
    let root = dir.join("Autosave");
    std::fs::write(&root, "a file where the folder should go").unwrap();
    let mut e = session(&root);
    run(&mut e, "track.new", json!({"name": "Vocal"}));
    assert!(run(&mut e, "session.recovery.list", json!({}))["autosave_error"].is_string());
    std::fs::remove_file(&root).unwrap();
    drop(e);
    assert_eq!(leftovers(&root).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Edits to recovered work that only waited for the next try are in what stays when another session
/// takes its place.
#[test]
fn edits_waiting_after_a_failed_autosave_stay_when_the_session_is_replaced() {
    let dir = folder("waiting-edit");
    let root = dir.join("Autosave");
    let mut e = session(&root);
    run(&mut e, "track.new", json!({"name": "Vocal"}));
    drop(e);
    let mut e = session(&root);
    let left = found(&mut e).remove(0);
    run(&mut e, "session.recovery.open", json!({"dir": left["dir"]}));

    // A folder in the session's place can't be replaced by a file.
    let file = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path().join("session.scraft");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    run(&mut e, "track.new", json!({"name": "Bass"}));
    assert!(run(&mut e, "session.recovery.list", json!({}))["autosave_error"].is_string());
    run(&mut e, "track.new", json!({"name": "Drums"}));
    std::fs::remove_dir(&file).unwrap();
    run(&mut e, "session.new", json!({"replace": true}));

    let left = found(&mut e).remove(0);
    run(&mut e, "session.recovery.open", json!({"dir": left["dir"]}));
    assert!(e.session().track_by_name("Drums").is_some(), "the edit that waited");
    drop(e);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Looking for leftovers takes each folder's lock for a moment, also a new session's.
#[test]
fn another_process_looking_for_leftovers_does_not_stop_an_autosave() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = folder("looking");
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                leftovers(&dir);
            }
        });
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        let failed = (0..150).filter(|_| {
            let w = Autosaver::new(dir.clone());
            w.write(e.session_arc(), None, None);
            let failed = w.flush().is_err();
            w.close(false);
            failed
        });
        let failed = failed.count();
        done.store(true, Ordering::Relaxed);
        assert_eq!(failed, 0);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// Each try copies the audio that is only in memory: a failed one leaves none of it behind.
#[test]
fn a_failing_autosave_does_not_pile_up_audio() {
    let dir = folder("pile");
    let mut e = Engine::default();
    e.replace_session(soundcraft_engine::demo::demo_session());
    let w = Autosaver::new(dir.clone());
    w.write(e.session_arc(), None, None);
    w.flush().unwrap();
    let made = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
    let audio = || std::fs::read_dir(made.join("Audio Files")).unwrap().count();
    let before = audio();
    assert!(before > 0);
    // A folder in the session's place can't be replaced by a file.
    std::fs::remove_file(made.join("session.scraft")).unwrap();
    std::fs::create_dir(made.join("session.scraft")).unwrap();
    e.replace_session(soundcraft_engine::demo::demo_session());
    for _ in 0..3 {
        w.write(e.session_arc(), None, None);
        assert!(w.flush().is_err());
    }
    assert_eq!(audio(), before);
    w.close(false);
    drop(w);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Saving a recovered session keeps the place of a file that is missing at the moment.
#[test]
fn a_file_missing_during_a_recovery_is_found_when_it_is_back() {
    let dir = folder("away");
    let song = dir.join("Song");
    let mut e = session(&dir.join("Autosave"));
    e.replace_session(soundcraft_engine::demo::demo_session());
    let file = song.join("Song.scraft");
    run(&mut e, "session.save_as", json!({"path": file}));
    let wav = std::fs::read_dir(song.join("Audio Files")).unwrap().next().unwrap().unwrap().path();
    let away = dir.join("away.wav");
    std::fs::rename(&wav, &away).unwrap();
    run(&mut e, "session.open", json!({"path": file}));
    run(&mut e, "track.new", json!({"name": "Vocal"}));
    drop(e);

    let mut e = session(&dir.join("Autosave"));
    let left = found(&mut e).remove(0);
    let opened = run(&mut e, "session.recovery.open", json!({"dir": left["dir"]}));
    assert!(!opened["missing"].as_array().unwrap().is_empty(), "{opened}");
    let saved = if opened["path"].is_null() { song.join("Recovered.scraft") } else { file };
    run(&mut e, "session.save_as", json!({"path": saved}));
    std::fs::rename(&away, &wav).unwrap();
    run(&mut e, "session.open", json!({"path": saved}));
    let s = e.session();
    assert!(s.sources.iter().all(|src| s.pool.get(src.id).is_some()));
    drop(e);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn work_being_recovered_is_not_opened_or_deleted_by_another() {
    let dir = folder("claimed");
    let mut e = session(&dir);
    run(&mut e, "track.new", json!({"name": "Vocal"}));
    drop(e);
    let left = leftovers(&dir).remove(0);
    let claim = autosave::claim(&left).unwrap();
    assert!(autosave::claim(&left).is_err() && autosave::discard(&left).is_err() && left.dir.join("session.scraft").is_file());
    assert!(claim.discard() && !left.dir.exists());
    assert!(autosave::claim(&left).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn saving_leaves_no_autosave_folder_in_an_agents_write_root() {
    let dir = folder("saved");
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let mut e = session(&dir);
    confine(AutomationRoots::new(&[&work], &[&work]).unwrap().as_ref(), || {
        run(&mut e, "track.new", json!({"name": "Vocal"}));
        // (waits for the write)
        found(&mut e);
        assert!(work.join(AGENT_FOLDER).is_dir());
        run(&mut e, "session.save", json!({"path": work.join("Song.scraft")}));
        let gone = (0..1000).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            !work.join(AGENT_FOLDER).exists()
        });
        assert!(gone, "while the session is still open");
    });
    drop(e);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Linux allows any bytes in a folder's name.
#[cfg(target_os = "linux")]
#[test]
fn work_in_a_folder_whose_name_is_not_text_is_listed_and_discarded() {
    use std::os::unix::ffi::OsStrExt as _;
    let dir = folder("not-text");
    let mut e = session(&dir);
    run(&mut e, "track.new", json!({"name": "Vocal"}));
    drop(e);
    let odd = dir.join(std::ffi::OsStr::from_bytes(b"Vocal \xff"));
    std::fs::rename(&leftovers(&dir)[0].dir, &odd).unwrap();
    let mut e = session(&dir);
    let left = found(&mut e);
    assert_eq!(left.len(), 1);
    run(&mut e, "session.recovery.discard", json!({"dir": left[0]["dir"]}));
    assert!(!odd.exists());
    drop(e);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn work_in_a_write_root_that_cannot_be_read_says_so() {
    let dir = folder("unreadable");
    let (read, write) = (dir.join("in"), dir.join("out"));
    std::fs::create_dir_all(&read).unwrap();
    std::fs::create_dir_all(&write).unwrap();
    let mut e = session(&dir);
    confine(AutomationRoots::new(&[&read], &[&write]).unwrap().as_ref(), || {
        run(&mut e, "track.new", json!({}));
        let listed = run(&mut e, "session.recovery.list", json!({}));
        assert!(listed["not_searched"].is_string() && listed["autosaving"] == true && listed["found"] == json!([]), "{listed}");
    });
    // With nowhere to write, nothing claims to be autosaved.
    confine(AutomationRoots::new(&[&read], &[]).unwrap().as_ref(), || {
        run(&mut e, "track.new", json!({}));
        let listed = run(&mut e, "session.recovery.list", json!({}));
        assert!(listed["autosaving"] == false && listed["autosave_error"].is_string(), "{listed}");
    });
    drop(e);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_link_in_a_recovery_folder_is_not_followed() {
    let dir = folder("links");
    let work = dir.join("work");
    let planted = work.join(AGENT_FOLDER).join("planted");
    std::fs::create_dir_all(&planted).unwrap();
    std::fs::write(planted.join("lock"), "").unwrap();
    let secret = dir.join("secret.json");
    std::fs::write(&secret, json!({"name": "SECRET"}).to_string()).unwrap();
    std::fs::write(planted.join("session.scraft"), json!({"name": "Planted"}).to_string()).unwrap();
    let listed = || confine(AutomationRoots::new(&[&work], &[&work]).unwrap().as_ref(), || found(&mut session(&dir)).len());
    assert_eq!(listed(), 1, "plain files are listed");
    for name in ["links", "take-folders.json", "session.scraft"] {
        let _ = std::fs::remove_file(planted.join(name));
        std::os::unix::fs::symlink(&secret, planted.join(name)).unwrap();
        assert_eq!(listed(), 0, "{name}");
        std::fs::remove_file(planted.join(name)).unwrap();
        if name == "links" {
            assert_eq!(listed(), 1, "without the link it is listed again");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A recovery folder in an agent's write root can be written by anyone who can write there: the
/// files it names outside the roots are neither looked up nor repaired.
#[test]
fn a_planted_recovery_folder_reaches_nothing_outside_the_roots() {
    let dir = folder("planted");
    let (work, outside) = (dir.join("work"), dir.join("outside"));
    let take = outside.join("Audio Files/Vox_01.wav");
    std::fs::create_dir_all(take.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    // A take whose header a recovery would repair.
    let audio: Vec<u8> = (0..960).flat_map(|i| (i as f32 / 1000.0).to_le_bytes()).collect();
    let bytes = [craft_audio::wav_float_header(48_000, 2, 100).unwrap(), audio].concat();
    std::fs::write(&take, &bytes).unwrap();
    let mut e = Engine::default();
    let track = e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap()["tracks"][0].clone();
    let song = outside.join("Song.scraft");
    e.execute("session.save", &json!({"path": song})).unwrap();
    let plan = json!({"start": 0, "pass": 0, "punch": null, "rate": 48_000, "takes": [{"track": track, "path": take, "channels": 2}]});
    let w = Autosaver::new(work.join(AGENT_FOLDER));
    w.write(e.session_arc(), Some(song.to_string_lossy().into_owned()), Some(serde_json::from_value(plan).unwrap()));
    drop(w);

    let roots = AutomationRoots::new(&[&dir], &[&work]).unwrap();
    let mut agent = session(&outside);
    confine(roots.as_ref(), || {
        let left = found(&mut agent);
        run(&mut agent, "session.recovery.open", json!({"dir": left[0]["dir"]}));
    });
    assert_eq!(std::fs::read(&take).unwrap(), bytes, "outside the write root");
    // Nor is the session file looked up from roots that don't hold it.
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let w = Autosaver::new(work.join(AGENT_FOLDER));
    w.write(e.session_arc(), Some(song.to_string_lossy().into_owned()), None);
    drop(w);
    let roots = AutomationRoots::new(&[&work], &[&work]).unwrap();
    confine(roots.as_ref(), || assert!(found(&mut session(&outside)).iter().any(|l| l["session_file"].is_null())));
    let _ = std::fs::remove_dir_all(&dir);
}
