//! A session that plays more files from disk than a program may keep open by default.

use std::io::Write;
use std::path::Path;
use std::process::Command;

use craft_audio::AudioBuffer;
use soundcraft_engine::model::{FileFormat, Session};

/// 16-bit mono, and long enough to play from disk however much memory there is.
const FRAMES: u32 = 1 << 23;

/// A silent WAV file of [`FRAMES`] frames. Its length is set, not written, so it takes next to no space.
fn long_take(path: &Path) -> std::io::Result<()> {
    let bytes = FRAMES * 2;
    let mut head = b"RIFF".to_vec();
    head.extend((36 + bytes).to_le_bytes());
    head.extend(b"WAVEfmt ");
    head.extend(16_u32.to_le_bytes());
    head.extend([1_u16, 1].into_iter().flat_map(u16::to_le_bytes));
    head.extend([48_000_u32, 96_000].into_iter().flat_map(u32::to_le_bytes));
    head.extend([2_u16, 16].into_iter().flat_map(u16::to_le_bytes));
    head.extend(b"data");
    head.extend(bytes.to_le_bytes());
    let mut file = std::fs::File::create(path)?;
    file.write_all(&head)?;
    file.set_len(head.len() as u64 + u64::from(bytes))
}

/// Each file played from disk stays open. The program asks for more open files as it starts, so all of them open
/// and the session can still be saved.
#[test]
fn more_files_from_disk_than_may_be_open_by_default_open_and_save() {
    let dir = std::env::temp_dir().join(format!("sc-cli-open-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("Audio Files")).unwrap();
    let mut s = Session::default();
    for i in 0..60 {
        let file = format!("Audio Files/{i}.wav");
        long_take(&dir.join(&file)).unwrap();
        soundcraft_engine::io::add_source(&mut s, &file, AudioBuffer::new(48_000, 1, 1), Some(&file), FileFormat::Wav);
    }
    for source in &mut s.sources {
        source.frames = u64::from(FRAMES);
        source.unsaved = false;
    }
    let session = dir.join("Song.scraft");
    std::fs::write(&session, s.to_json().unwrap()).unwrap();

    // It starts with a limit of 48 open files, as a program opened from the macOS Finder does with 256.
    let output = Command::new("sh")
        .args(["-c", "ulimit -S -n 48 && exec \"$0\" \"$@\""])
        .arg(crate::common::soundcraft_cli_binary())
        .args(["run", "--in"])
        .arg(&session)
        .args(["--cmd", r#"track.new={"name":"Added"}"#, "--in-place", "--save"])
        .arg(&session)
        .env("SOUNDCRAFT_NO_PREFS", "1")
        .output()
        .unwrap();
    let saved = std::fs::read_to_string(&session).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    assert!(!errors.contains(".wav"), "every file opens: {errors}");
    assert!(saved.contains("Added"));
}
