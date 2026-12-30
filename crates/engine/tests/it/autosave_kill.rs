//! A process killed with unsaved work leaves an autosave that the next launch offers, with every
//! edit made before the kill (#2880, step 5: "however it closes while editing"). The other autosave
//! tests end by dropping the autosaver, which closes the folder politely; here the OS ends the
//! process, so the folder's lock and files are exactly what a crash leaves. The kill comes after the
//! autosave is complete: one in the middle of a write, or edits not yet written, are not covered.

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::autosave::{Autosaver, leftovers, recover};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const ROOT: &str = "SOUNDCRAFT_KILL_TEST_ROOT";
const CHILD: &str = "autosave_kill::the_process_the_kill_test_ends";

/// The edits of an editing session, the same in the process that is killed and in the check.
fn edit(e: &mut Engine) {
    for (name, db) in [("Vocal", -6), ("Bass", -9)] {
        let track = e.execute("track.new", &json!({"name": name})).unwrap()["tracks"][0].clone();
        e.execute("mix.volume", &json!({"tracks": [track], "db": db})).unwrap();
        e.execute("mix.insert", &json!({"track": track, "slot": 0, "plugin": "compressor"})).unwrap();
    }
    e.execute("markers.add", &json!({"name": "Chorus", "at": {"seconds": 30}})).unwrap();
}

/// The document as `session.inspect` reports it, without what opening or recovering changes on purpose.
fn inspect(e: &mut Engine) -> Value {
    let mut v = e.execute("session.inspect", &json!({"detail": "full"})).unwrap();
    for key in ["path", "dirty", "undo", "redo"] {
        v.as_object_mut().unwrap().remove(key);
    }
    v
}

/// Not a test of its own: the parent test starts this binary again to run it. It edits, waits for the
/// autosave to reach the disk, says so and waits to be killed.
#[test]
fn the_process_the_kill_test_ends() {
    let Some(root) = std::env::var_os(ROOT) else { return };
    let mut e = Engine::default();
    let autosaver = Autosaver::new(root.into());
    edit(&mut e);
    autosaver.write(e.session_arc(), None, None);
    autosaver.flush().unwrap();
    println!("autosaved");
    std::thread::sleep(Duration::from_secs(300));
}

/// Kills the child on the way out, also when an assertion fails first.
struct Doomed(Child);

impl Drop for Doomed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_killed_process_leaves_its_unsaved_edits_for_the_next_launch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("autosave");
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", CHILD, "--nocapture", "--test-threads=1"])
        .env(ROOT, &root)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = Doomed(child);
    let out = child.0.stdout.take().unwrap();
    // A reader thread, so a child that hangs fails the test after the deadline instead of blocking it.
    let (tx, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).for_each(|l| drop(tx.send(l))));
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = lines.recv_timeout(left).expect("the child did not autosave within 60 s, or ended without saying so");
        if line.ends_with("autosaved") {
            break;
        }
    }

    assert!(child.0.try_wait().unwrap().is_none(), "the child must still be running when it is killed");
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());

    // Windows may take a moment to release the locks of a process that has ended.
    let mut left = leftovers(&root);
    for _ in 0..50 {
        if !left.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        left = leftovers(&root);
    }
    assert_eq!(left.len(), 1, "a killed process's autosave is offered, not held by its dead owner");
    let mut recovered = Engine::default();
    recover(&mut recovered, &left[0]).unwrap();
    let mut expected = Engine::default();
    edit(&mut expected);
    assert_eq!(inspect(&mut recovered), inspect(&mut expected));
}
