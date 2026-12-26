//! A short command saves the waveform overviews of the takes it opens before it exits.

use std::path::{Path, PathBuf};
use std::process::Command;

/// More samples than a take held in memory may have, so it plays from disk and has an overview.
const SAMPLES: usize = (1 << 23) + 1;

fn run(args: &[&str]) {
    let out = Command::new(crate::common::soundcraft_cli_binary()).env("SOUNDCRAFT_NO_PREFS", "1").arg("run").args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

fn cached(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder).map(|dir| dir.map(|f| f.unwrap().path()).collect()).unwrap_or_default()
}

#[test]
fn a_short_run_saves_the_overview_of_a_long_take_before_it_exits() {
    let dir = std::env::temp_dir().join(format!("sc-cli-waveform-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (take, session) = (dir.join("take.wav"), dir.join("Song").join("Song.scraft"));
    let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![(0..SAMPLES).map(|i| (i % 200) as f32 / 400.0).collect()] };
    let options = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Int16);
    std::fs::write(&take, craft_audio::encode(&buf, &options).unwrap()).unwrap();
    let import = format!("file.import_audio={}", serde_json::json!({ "path": take }));
    run(&["--cmd", &import, "--save", session.to_str().unwrap()]);

    let cache = dir.join("Song").join("Waveform Cache");
    let _ = std::fs::remove_dir_all(&cache);
    run(&["--in", session.to_str().unwrap()]);
    let files = cached(&cache);
    assert!(files.len() == 1 && files[0].extension().is_some_and(|e| e == "peaks"), "{files:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
