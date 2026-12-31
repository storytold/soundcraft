//! What asks a program to end, sent to one that plays: the commands after it still run.

use crate::common::soundcraft_cli_binary;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Starts a long Play with the signals `ignored` ignored, as `nohup` does with `HUP`, then sends
/// `sent`. Whether the session was saved after it, and what was written to stderr.
fn saved_after(ignored: &str, sent: &[&str]) -> (bool, String) {
    let dir = std::env::temp_dir().join(format!("sc-cli-stop-{}-{}", sent.join("-"), std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let song = dir.join("song.scraft");
    // A file the first command saves says that Play comes next.
    let begun = dir.join("begun.scraft");
    let script = dir.join("play.txt");
    let lines = format!("track.new\nsession.save_as {}\ntransport.play {{\"seconds\":600}}\n", serde_json::json!({"path": begun}));
    std::fs::write(&script, lines).unwrap();
    let mut sh = Command::new("sh");
    sh.arg("-c").arg(format!("trap '' {ignored}; exec \"$@\"")).arg("sh");
    let child = sh.arg(soundcraft_cli_binary()).arg("script").arg(&script).arg("--save").arg(&song);
    let child = child.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
    let since = Instant::now();
    while !begun.exists() && since.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(20));
    }
    for signal in sent {
        std::thread::sleep(Duration::from_secs(2));
        assert!(Command::new("kill").args(["-s", signal, &child.id().to_string()]).status().unwrap().success());
    }
    let out = child.wait_with_output().unwrap();
    let saved = song.exists();
    let _ = std::fs::remove_dir_all(&dir);
    (saved, String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn a_program_started_with_nohup_still_stops_and_saves() {
    for sent in ["INT", "TERM"] {
        // The hang-up comes first and must not end it.
        let (saved, said) = saved_after("HUP", &["HUP", sent]);
        assert!(saved && !said.contains("without saving"), "{sent}: {said}");
    }
}
