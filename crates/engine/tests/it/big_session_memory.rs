//! Opening and mixing long recordings never loads them whole, not even for a moment.

#[path = "../../examples/session_bench/memory.rs"]
mod memory;

use std::path::Path;
use std::process::Command;

/// Set for the copy of this test that measures: peak memory needs a process that did nothing else.
const SESSION: &str = "SOUNDCRAFT_TEST_BIG_SESSION";

#[test]
fn long_recordings_are_not_loaded_whole_while_opening_or_mixing() {
    if let Some(session) = std::env::var_os(SESSION) {
        println!("\ngrew {}", memory::growth(Path::new(&session), 30).unwrap());
        return;
    }
    // Just long enough for a recording to play from disk.
    let (tracks, frames) = (4, 1 << 23);
    let dir = tempfile::tempdir().unwrap();
    let session = memory::write_session(dir.path(), tracks, frames).unwrap();
    let test = "big_session_memory::long_recordings_are_not_loaded_whole_while_opening_or_mixing";
    let out = Command::new(std::env::current_exe().unwrap()).args([test, "--exact", "--nocapture"]).env(SESSION, &session).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}{}", String::from_utf8_lossy(&out.stderr));
    let grew: u64 = text.lines().find_map(|l| l.strip_prefix("grew ")).expect("a memory figure").trim().parse().unwrap();
    let whole = memory::decoded(tracks, frames);
    assert!(grew > 0 && grew < whole / 2, "{grew} bytes for recordings of {whole} bytes");
}
