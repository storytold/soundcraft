//! Files kept online are left alone by a preview that may not download them. Only Windows lets a test mark a file so.
#![allow(clippy::unwrap_used)]

use soundcraft_engine::io::{PreviewSource, kept_online};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;

#[test]
fn a_file_kept_online_plays_only_when_it_may_be_downloaded() {
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
    let dir = tempfile::tempdir().unwrap();
    let (here, away) = (dir.path().join("Here.wav"), dir.path().join("Away.wav"));
    let mut e = soundcraft_engine::demo::demo_engine();
    e.execute("file.bounce_mix", &serde_json::json!({"path": here, "start": 0, "end": 4800})).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .attributes(FILE_ATTRIBUTE_OFFLINE)
        .open(&away)
        .unwrap()
        .write_all(&std::fs::read(&here).unwrap())
        .unwrap();
    assert!(!kept_online(&std::fs::metadata(&here).unwrap()) && kept_online(&std::fs::metadata(&away).unwrap()));
    let opens = |path, download| PreviewSource::later(path).downloading(download).decoder(|| true).is_ok();
    assert!(opens(&here, false) && opens(&away, true));
    let left = PreviewSource::later(&away).downloading(false).decoder(|| true).err().unwrap();
    assert!(PreviewSource::left_online(&left), "{left}");
}
