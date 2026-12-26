#![cfg(not(target_arch = "wasm32"))]

use serde_json::json;
use soundcraft_engine::{Engine, io};
use soundcraft_model::{ChannelFormat, Clip, FileFormat, TrackKind};
use std::path::PathBuf;
use std::sync::Arc;

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("soundcraft-session-copy-{label}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture() -> Engine {
    let mut e = Engine::default();
    let session = e.session_mut();
    let sample_rate = session.sample_rate.hz();
    let source =
        io::add_source(session, "Impulse", craft_audio::AudioBuffer { sample_rate, channels: vec![vec![1.25, -0.0, -2.0]] }, None, FileFormat::Wav);
    let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Track"));
    let id = session.new_clip_id();
    soundcraft_engine::edit::place_clip(session, track, Clip::audio(id, "Impulse", source, 0, 0, 3));
    e
}

#[test]
fn missing_audio_blocks_explicit_copy_but_not_ordinary_save() {
    let dir = Scratch::new("missing");
    let mut e = fixture();
    let source = e.session().sources[0].id;
    e.session_mut().pool.remove(source);
    let snapshot = e.session_arc();
    let preview = e.execute("session.save_copy_preview", &json!({})).unwrap();
    assert_eq!(preview["ready"], false);
    assert_eq!(preview["missing_audio"], 1);
    let copy = dir.0.join("blocked/Copy.scraft");
    assert!(e.execute("session.save_copy", &json!({"path": copy})).is_err());
    assert!(!copy.parent().unwrap().exists());
    assert!(Arc::ptr_eq(&snapshot, &e.session_arc()));
    let save = dir.0.join("ordinary/Saved.scraft");
    e.execute("session.save_as", &json!({"path": save})).unwrap();
    assert!(save.is_file());
}

#[test]
fn strict_copy_reopens_with_identical_audio_without_replacing_the_live_document() {
    let dir = Scratch::new("complete");
    let mut e = fixture();
    let snapshot = e.session_arc();
    let expected: Vec<_> = snapshot.pool.get(snapshot.sources[0].id).unwrap().buffer.channels[0].iter().map(|n| n.to_bits()).collect();
    let copy = dir.0.join("target/Copy.scraft");
    let preview = e.execute("session.save_copy_preview", &json!({})).unwrap();
    assert_eq!(preview["ready"], true);
    let result = e.execute("session.save_copy", &json!({"path": copy})).unwrap();
    assert_eq!(result["audio_complete"], true);
    assert_eq!(result["full_session_portability"], "not_assessed");
    assert!(Arc::ptr_eq(&snapshot, &e.session_arc()));
    assert!(e.path.is_none());
    let mut reopened = Engine::default();
    assert!(io::open_session(&mut reopened, copy).unwrap().is_empty());
    let session = reopened.session();
    let actual: Vec<_> = session.pool.get(session.sources[0].id).unwrap().buffer.channels[0].iter().map(|n| n.to_bits()).collect();
    assert_eq!(actual, expected);
}

#[test]
fn an_open_disk_stream_is_packaged_and_reopens_with_its_source_samples() {
    let dir = Scratch::new("stream");
    let mut e = fixture();
    let session = e.session_mut();
    let id = session.sources[0].id;
    let audio = session.pool.get(id).unwrap().buffer.clone();
    let samples: Vec<_> = audio.channels[0].iter().map(|n| n.to_bits()).collect();
    let data =
        craft_audio::encode(&audio, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32))
            .unwrap();
    let input = dir.0.join("Backing.wav");
    std::fs::write(&input, data).unwrap();
    let stream = soundcraft_mix::open_streamed(&input, audio.sample_rate, 0).unwrap().unwrap();
    assert_eq!(stream.buffer.frames(), 0);
    session.pool.insert(id, stream);
    assert_eq!(e.execute("session.save_copy_preview", &json!({})).unwrap()["ready"], true);

    let copy = dir.0.join("copy/Copy.scraft");
    e.execute("session.save_copy", &json!({"path": copy})).unwrap();
    let mut reopened = Engine::default();
    assert!(io::open_session(&mut reopened, copy).unwrap().is_empty());
    let out = &reopened.session().pool.get(id).unwrap().buffer.channels[0];
    assert_eq!(out.iter().map(|n| n.to_bits()).collect::<Vec<_>>(), samples);
}

#[test]
fn mismatched_metadata_and_dangling_clip_references_do_not_publish_a_copy() {
    let dir = Scratch::new("invalid");
    let mut e = fixture();
    e.session_mut().sources[0].frames += 1;
    let preview = e.execute("session.save_copy_preview", &json!({})).unwrap();
    assert_eq!(preview["missing_audio"], 0);
    assert_eq!(preview["invalid_audio"], 1);
    let invalid = dir.0.join("invalid/Copy.scraft");
    assert!(e.execute("session.save_copy", &json!({"path": invalid})).is_err());
    assert!(!invalid.parent().unwrap().exists());

    let mut e = fixture();
    e.session_mut().sources.clear();
    let preview = e.execute("session.save_copy_preview", &json!({})).unwrap();
    assert_eq!(preview["invalid_audio"], 1);
    let dangling = dir.0.join("dangling/Copy.scraft");
    assert!(e.execute("session.save_copy", &json!({"path": dangling})).is_err());
    assert!(!dangling.parent().unwrap().exists());
}

#[test]
fn same_folder_stream_copy_is_complete_deduplicated_and_never_publishes_a_truncated_take() {
    let dir = Scratch::new("same-folder");
    let audio_dir = dir.0.join("Audio Files");
    std::fs::create_dir(&audio_dir).unwrap();
    let input = audio_dir.join("Impulse.wav");
    let mut e = fixture();
    let session = e.session_mut();
    let id = session.sources[0].id;
    let audio = session.pool.get(id).unwrap().buffer.clone();
    let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
    let data = craft_audio::encode(&audio, &opts).unwrap();
    std::fs::write(&input, &data).unwrap();
    session.folder = Some(dir.0.clone());
    session.sources[0].path = "Audio Files/Impulse.wav".into();
    session.pool.insert(id, soundcraft_mix::open_streamed(&input, audio.sample_rate, 0).unwrap().unwrap());

    let copy = dir.0.join("Copy.scraft");
    e.execute("session.save_copy", &json!({"path": copy})).unwrap();
    assert_eq!(std::fs::read(&input).unwrap(), data, "the original name stays untouched");
    let again = e.execute("session.save_copy", &json!({"path": dir.0.join("Again.scraft")})).unwrap();
    assert_eq!(again["audio_files_written"], 0);
    let mut reopened = Engine::default();
    assert!(io::open_session(&mut reopened, &copy).unwrap().is_empty());
    let copied = &reopened.session().pool.get(id).unwrap().buffer;
    assert_eq!(copied.channels[0].iter().map(|n| n.to_bits()).collect::<Vec<_>>(), audio.channels[0].iter().map(|n| n.to_bits()).collect::<Vec<_>>());

    let before: std::collections::HashSet<_> = std::fs::read_dir(&audio_dir).unwrap().map(|item| item.unwrap().file_name()).collect();
    let file = std::fs::OpenOptions::new().write(true).open(&input).unwrap();
    file.set_len(20).unwrap();
    let broken = dir.0.join("Broken.scraft");
    assert!(e.execute("session.save_copy", &json!({"path": broken})).is_err());
    assert!(!broken.exists(), "a short source must not publish the session");
    let after: std::collections::HashSet<_> = std::fs::read_dir(&audio_dir).unwrap().map(|item| item.unwrap().file_name()).collect();
    assert_eq!(after, before, "failed writes clean up their isolated stage");
}

#[test]
fn a_linked_source_is_reported_and_stays_external_on_reopen() {
    let dir = Scratch::new("linked");
    let mut e = fixture();
    let wav = dir.0.join("original.wav");
    let id = e.session().sources[0].id;
    let options = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
    std::fs::write(&wav, craft_audio::encode(&e.session().pool.get(id).unwrap().buffer, &options).unwrap()).unwrap();
    let source = &mut e.session_mut().sources[0];
    source.path = wav.to_string_lossy().into_owned();
    source.reference.external = true;
    source.unsaved = false;
    let preview = e.execute("session.save_copy_preview", &json!({})).unwrap();
    assert_eq!(preview["linked_audio"], 1);
    let copy = dir.0.join("dest/Copy.scraft");
    let result = e.execute("session.save_copy", &json!({"path":copy})).unwrap();
    assert_eq!(result["linked_audio"], 1);
    assert_eq!(result["audio_complete"], false);
    let mut reopened = Engine::default();
    assert!(io::open_session(&mut reopened, copy).unwrap().is_empty());
    assert_eq!(PathBuf::from(&reopened.session().sources[0].path), wav);
    assert!(reopened.session().sources[0].reference.external);
}

#[test]
fn a_same_folder_copy_preserves_unrelated_staging_files_and_restores_changed_pcm() {
    let dir = Scratch::new("changed-pcm");
    let mut e = fixture();
    let original = dir.0.join("Original.scraft");
    e.execute("session.save_as", &json!({"path":original})).unwrap();
    let src = &e.session().sources[0];
    let id = src.id;
    let input = dir.0.join(&src.path);
    let sentinel = dir.0.join("Copy.scraft.tmp");
    std::fs::write(&sentinel, b"keep").unwrap();
    let expected: Vec<_> = e.session().pool.get(id).unwrap().buffer.channels[0].iter().map(|x| x.to_bits()).collect();
    let copy = dir.0.join("Copy.scraft");
    let intact = e.execute("session.save_copy", &json!({"path":copy})).unwrap();
    assert_eq!(intact["audio_files_written"], 0);
    assert_eq!(std::fs::read(sentinel).unwrap(), b"keep");
    std::fs::write(&input, b"cut").unwrap();
    let next = dir.0.join("Next.scraft");
    e.execute("session.save_copy", &json!({"path":next})).unwrap();
    assert_eq!(std::fs::read(input).unwrap(), b"cut");
    let mut opened = Engine::default();
    assert!(io::open_session(&mut opened, next).unwrap().is_empty());
    assert_eq!(opened.session().pool.get(id).unwrap().buffer.channels[0].iter().map(|x| x.to_bits()).collect::<Vec<_>>(), expected);
}
