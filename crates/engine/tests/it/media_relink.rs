use craft_audio::{AudioBuffer, BitDepth, EncodeFormat, EncodeOptions};
use serde_json::json;
use soundcraft_engine::{Engine, io};
use soundcraft_model::{Clip, SourceId};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!("soundcraft-relink-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn wav(level: f32, channels: usize, frames: usize, rate: u32) -> Vec<u8> {
    craft_audio::encode(
        &AudioBuffer { sample_rate: rate, channels: vec![vec![level; frames]; channels] },
        &EncodeOptions::new(EncodeFormat::Wav).with_bit_depth(BitDepth::Float32),
    )
    .unwrap()
}

fn imported(bytes: &[u8]) -> (Engine, SourceId) {
    let mut e = Engine::default();
    let result = io::import_audio_bytes(&mut e, "take.wav", bytes, None, None, 12_000).unwrap();
    let id = SourceId(result["source"].as_u64().unwrap());
    let mut session = e.session().clone();
    session.sources[0].time_reference = 123_456;
    let clip = &mut session.tracks[0].playlists[0].clips[0];
    clip.content = soundcraft_model::ClipContent::Audio { source: id, offset: 7 };
    clip.length -= 10;
    let mut alternate = soundcraft_model::Playlist::new("Alternate");
    alternate.clips.push(Clip::audio(session.new_clip_id(), "Alternate", id, 4, 24_000, 8));
    session.tracks[0].playlists.push(alternate);
    (Engine::new(session), id)
}

fn missing(mut e: Engine, id: SourceId) -> Engine {
    let mut session = e.session().clone();
    session.pool.remove(id);
    e.replace_session(session);
    e
}

fn relink(e: &mut Engine, id: SourceId, path: &Path, allow: bool) -> soundcraft_engine::Result<serde_json::Value> {
    e.execute("media.relink", &json!({"source": id.0, "path": path.to_string_lossy(), "allow_unverified": allow}))
}

#[test]
fn one_edit_restores_shared_references_and_checks_saved_digest() {
    let f = Fixture::new();
    let bytes = wav(0.25, 1, 64, 48000);
    let path = f.path("picked.wav");
    std::fs::write(&path, &bytes).unwrap();
    let (e, id) = imported(&bytes);
    let mut e = missing(e, id);
    let mut twin = e.session().sources[0].clone();
    let other = SourceId(909);
    twin.id = other;
    e.session_mut().sources.push(twin);
    let tracks = e.session().tracks.clone();
    assert_eq!(relink(&mut e, id, &path, true).unwrap()["relinked"], 2);
    for key in [id, other] {
        assert!(e.session().pool.contains(key));
    }
    assert_eq!(e.session().tracks, tracks);
    e.execute("edit.undo", &json!({})).unwrap();
    for key in [id, other] {
        assert!(!e.session().pool.contains(key));
    }
    e.execute("edit.redo", &json!({})).unwrap();
    let file = f.path("Song.scraft");
    io::save_session(&mut e, file.to_str().unwrap()).unwrap();
    let mut new = Engine::default();
    assert!(io::open_session(&mut new, &file).unwrap().is_empty());
    assert!(new.session().pool.contains(id));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    let mut new = missing(new, id);
    let wrong = f.path("wrong.wav");
    std::fs::write(&wrong, wav(0.3, 1, 64, 48000)).unwrap();
    assert!(relink(&mut new, id, &wrong, true).is_err());
    relink(&mut new, id, &path, false).unwrap();
}

#[test]
fn refused_candidates_leave_the_document_alone() {
    let f = Fixture::new();
    let bytes = wav(0.25, 1, 64, 48000);
    let path = f.path("picked.wav");
    let (e, id) = imported(&bytes);
    let mut e = missing(e, id);
    let before = e.session().clone();
    for data in [wav(0.25, 1, 63, 48000), wav(0.25, 2, 64, 48000), wav(0.25, 1, 64, 24000), vec![0; 15]] {
        std::fs::write(&path, data).unwrap();
        assert!(relink(&mut e, id, &path, true).is_err());
        assert_eq!(e.session(), &before);
        assert!(!e.session().pool.contains(id));
    }
    std::fs::write(&path, &bytes).unwrap();
    assert!(relink(&mut e, id, &path, false).is_err());
    assert_eq!(e.session(), &before);
    assert!(e.undo_label().is_none());
}

#[test]
fn relink_refuses_the_directory_left_by_an_absent_recording_drive() {
    let f = Fixture::new();
    let bytes = wav(0.25, 1, 64, 48000);
    let (e, id) = imported(&bytes);
    let mut e = missing(e, id);
    let folder = f.path("Stage");
    std::fs::create_dir(&folder).unwrap();
    let path = folder.join("candidate.wav");
    std::fs::write(&path, &bytes).unwrap();
    e.media_catalog.enabled = true;
    e.media_catalog.folders = vec![folder.clone()];
    e.media_catalog.mounts.insert(folder.clone(), folder);
    assert!(relink(&mut e, id, &path, true).unwrap_err().to_string().contains("disconnected"));
    assert!(!e.session().pool.contains(id));
    assert!(e.undo_label().is_none());
    e.media_catalog.mounts.clear();
    relink(&mut e, id, &path, true).unwrap();
}

#[test]
fn save_as_cannot_publish_a_live_link_on_an_unavailable_share() {
    let f = Fixture::new();
    let bytes = wav(0.25, 1, 64, 48000);
    let (e, id) = imported(&bytes);
    let mut e = missing(e, id);
    let local = f.path("picked.wav");
    std::fs::write(&local, &bytes).unwrap();
    relink(&mut e, id, &local, true).unwrap();
    // Model the stored UNC spelling, without contacting any network file.
    e.session_mut().sources[0].path = r"\\studio.invalid\recordings\picked.wav".into();
    let dest = f.path("Copy.scraft");
    let (written, warnings) = io::save_session_copy(&mut e, dest.to_str().unwrap()).unwrap();
    assert_eq!(written, 1);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(dest.is_file());
    assert!(e.session().pool.contains(id));
    let mut reopened = Engine::default();
    assert!(io::open_session(&mut reopened, &dest).unwrap().is_empty());
    let src = &reopened.session().sources[0];
    assert!(!src.reference.external, "copy must not publish an unreachable external link");
    assert!(src.path.starts_with("Audio Files/"), "got {}", src.path);
    assert!(reopened.session().pool.contains(id));
}
