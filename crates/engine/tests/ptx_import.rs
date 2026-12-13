//! End-to-end checks of the `.ptx` session import against own-work fixtures: a synthetic
//! session container (per-page XOR layout) plus real WAV files, never a proprietary sample.
use craft_audio::{AudioBuffer, BitDepth, EncodeOptions};
use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Session, TrackKind};
use soundcraft_time::SampleRate;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

const PAGE: usize = 4096;
const MAGIC: &[u8; 16] = b"0010111100101011";

/// Own-work encoder: wrap a decoded body in the per-page XOR layout. Zeros dominate every page,
/// so the reader's mode-key decoding recovers the body exactly.
fn encode_ptx(body: &[u8]) -> Vec<u8> {
    let key = 0x5au8;
    body.chunks(PAGE).flat_map(|chunk| chunk.iter().map(move |b| b ^ key)).collect()
}

fn evaw(name: &str) -> Vec<u8> {
    let mut out = (name.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(b"EVAW");
    out
}

/// Own-work track-table row: `2a 00 00 00` + GUID + packed id (high byte kind, low bits seq) +
/// `00` + `[u32 len][name]`.
fn track_rec(guid: [u8; 8], kind: u8, seq: u8, name: &str) -> Vec<u8> {
    let mut out = b"\x2a\x00\x00\x00".to_vec();
    out.extend_from_slice(&guid);
    out.extend_from_slice(&((u32::from(kind) << 24) | u32::from(seq)).to_le_bytes());
    out.push(0);
    out.extend_from_slice(&(name.len() as u32).to_le_bytes());
    out.extend_from_slice(name.as_bytes());
    out
}

/// Own-work clip record: the verified skeleton, `[u32 len][name]`, the 5-byte base-region flag,
/// and the verified tail: length, X = Y = timeline start, all `u24`.
fn clip_rec(name: &str, start: u32, frames: u32) -> Vec<u8> {
    let mut out = vec![0x5a, 0x02, 0x00, 0x60, 0x00, 0x00, 0x00, 0x29, 0x26, 0x5a, 0x01, 0x00, 0x40, 0x00, 0x00, 0x00, 0x28, 0x26];
    out.extend_from_slice(&(name.len() as u32).to_le_bytes());
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(&[0x00, 0x00, 0x30, 0x33, 0x00]);
    let u24 = |v: u32| vec![v as u8, (v >> 8) as u8, (v >> 16) as u8];
    out.extend_from_slice(&u24(frames));
    out.extend_from_slice(&u24(start));
    out.extend_from_slice(&u24(start));
    out
}

/// Own-work fixture of the constant-tempo block: anchor, base `f64` at +68, session rate `f64`
/// at +94 and an override `f64` at +102 (the offsets verified on real sessions).
fn tempo_block(base: f64, rate: f64, override_: f64) -> Vec<u8> {
    const ANCHOR: &[u8] = &[0x5a, 0x03, 0x00, 0x5f, 0x00, 0x00, 0x00, 0x28, 0x20, b'T', b'e', b'm', b'p', b'o'];
    let mut out = ANCHOR.to_vec();
    out.resize(68, 0);
    out.extend_from_slice(&base.to_le_bytes());
    out.resize(94, 0);
    out.extend_from_slice(&rate.to_le_bytes());
    out.resize(102, 0);
    out.extend_from_slice(&override_.to_le_bytes());
    out
}

/// Decoded body: magic, a separator, a version string, then one `EVAW` record per media name,
/// an optional structure payload and a constant-tempo block (120 base, 44.1 kHz, 148 override).
fn session_body(extra_names: &[&str], structure: &[u8]) -> Vec<u8> {
    let mut out = vec![0x00];
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(b"Info");
    out.push(0);
    out.extend_from_slice(b"0.0.1 ");
    out.extend(evaw("kick.wav"));
    out.extend(evaw("bus.wav"));
    for extra in extra_names {
        out.extend(evaw(extra));
    }
    out.extend_from_slice(structure);
    out.extend(tempo_block(120.0, 44100.0, 148.0));
    while out.len() % PAGE != 0 {
        out.push(0);
    }
    out
}

struct Fixture {
    dir: PathBuf,
    ptx: String,
}
impl Fixture {
    /// Session folder with `Audio Files/kick.wav` (subfolder layout) and `bus.wav` (flat),
    /// both mono 44.1 kHz, listed by name in the container.
    fn new(structure: &[u8]) -> Self {
        Self::build(&[], structure)
    }

    fn build(extra_names: &[&str], structure: &[u8]) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("soundcraft-ptx-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(dir.join("Audio Files")).unwrap();
        let encode = || {
            craft_audio::encode(
                &AudioBuffer { sample_rate: 44100, channels: vec![vec![0.0; 44_100]] },
                &EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16),
            )
            .unwrap()
        };
        std::fs::write(dir.join("Audio Files").join("kick.wav"), encode()).unwrap();
        std::fs::write(dir.join("bus.wav"), encode()).unwrap();
        let ptx = dir.join("Demo Session.ptx");
        std::fs::write(&ptx, encode_ptx(&session_body(extra_names, structure))).unwrap();
        Self { dir, ptx: ptx.to_string_lossy().into_owned() }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn preview_of(f: &Fixture, engine: &mut Engine) -> Value {
    engine.execute("file.preview_ptx", &json!({"path": f.ptx})).unwrap()
}

#[test]
fn preview_inventories_media_without_touching_the_session() {
    let f = Fixture::new(&[]);
    let mut e = Engine::default();
    let before = e.session().to_json().unwrap();
    let out = preview_of(&f, &mut e);
    assert_eq!(out["name"], "Demo Session");
    assert_eq!(out["sample_rate"], 44100);
    assert_eq!(out["version"], "0.0.1");
    assert_eq!(out["media_total"], 2);
    assert_eq!(out["media_kept"], 2);
    assert_eq!(out["tempo"], 148.0);
    let sources = out["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2);
    let names: Vec<_> = sources.iter().map(|s| s["name"].as_str().unwrap().to_string()).collect();
    assert!(names.contains(&"kick.wav".to_string()), "subfolder media missing: {names:?}");
    assert!(names.contains(&"bus.wav".to_string()), "flat media missing: {names:?}");
    let warnings = out["warnings"].as_array().unwrap();
    assert!(warnings.iter().any(|w| w.as_str().unwrap().contains("shell")), "scope warning missing: {warnings:?}");
    assert_eq!(e.session().to_json().unwrap(), before, "preview mutated the session");
}

#[test]
fn import_merges_sources_and_adopts_the_shell_as_one_undo_step() {
    let f = Fixture::new(&[]);
    let mut e = Engine::default();
    let before = e.session().to_json().unwrap();
    let report = e.execute("file.import_ptx", &json!({"path": f.ptx})).unwrap();
    assert_eq!(report["tracks_merged"], 0);
    assert_eq!(report["clips_placed"], 0);
    assert_eq!(report["sources_merged"], 2);
    assert_eq!(report["media_total"], 2);
    assert_eq!(report["media_kept"], 2);
    assert_eq!(e.session().sample_rate.hz(), 44100);
    assert_eq!(e.session().name, "Demo Session");
    assert_eq!(e.session().tracks.len(), 0);
    assert_eq!(e.session().sources.len(), 2);
    assert_eq!(e.session().pool.len(), 2, "every source must have its audio attached");
    // The constant tempo lands on the empty destination.
    assert_eq!(report["tempo"], 148.0);
    assert_eq!(report["tempo_applied"], true);
    assert_eq!(e.session().tempo.tempo_at_tick(0), 148.0);
    assert_eq!(e.undo_label(), Some("Session Data (.ptx)..."));
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(e.session().to_json().unwrap(), before, "undo did not revert the import");
}

#[test]
fn tracks_and_clips_merge_into_the_session() {
    // One audio track row and one clip record naming it; the clip points at kick.wav and
    // starts at its verified X offset.
    let structure = [track_rec([0x11; 8], 0, 0, "Kick"), clip_rec("Kick", 1_000, 22_050)].concat();
    let f = Fixture::new(&structure);
    let mut e = Engine::default();
    let report = e.execute("file.import_ptx", &json!({"path": f.ptx})).unwrap();
    assert_eq!(report["tracks_decoded"], 1);
    assert_eq!(report["tracks_merged"], 1);
    assert_eq!(report["clips_placed"], 1);
    let s = e.session();
    assert_eq!(s.tracks.len(), 1);
    assert_eq!(s.tracks[0].name, "Kick");
    let clips = s.tracks[0].clips();
    assert_eq!(clips.len(), 1, "the named clip must land on its track");
    assert!(clips[0].length > 0 && clips[0].length <= 44_100, "clip length outside the source: {}", clips[0].length);
    assert_eq!(s.sources.len(), 2);
    assert_eq!(s.pool.len(), 2);
}

#[test]
fn imported_media_plays_from_its_files_without_copying() {
    // Every PCM source streams from its own file as a stub: the import must not decide how much
    // memory a large session uses, and the files stay external references.
    let f = Fixture::new(&[]);
    let mut e = Engine::default();
    let report = e.execute("file.import_ptx", &json!({"path": f.ptx})).unwrap();
    assert_eq!(report["sources_merged"], 2);
    let s = e.session();
    let streamed = s.sources.iter().filter(|src| s.pool.get(src.id).is_some_and(|a| a.buffer.channels.iter().all(Vec::is_empty))).count();
    assert_eq!(streamed, 2, "both sources must stream from disk");
    assert!(s.sources.iter().all(|src| !src.unsaved), "sources must stay external references");
}

#[test]
fn a_non_empty_destination_keeps_its_tempo_and_is_told() {
    // Same rate but existing content: the shell import must not overwrite the tempo map.
    let f = Fixture::new(&[]);
    let mut s = Session::new("Existing", SampleRate::HZ_44100);
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Keep"));
    let mut e = Engine::new(s);
    let report = e.execute("file.import_ptx", &json!({"path": f.ptx})).unwrap();
    assert_eq!(report["tempo"], 148.0);
    assert_eq!(report["tempo_applied"], false);
    assert_eq!(e.session().tempo.tempo_at_tick(0), 120.0);
    let warnings = report["warnings"].as_array().unwrap();
    assert!(warnings.iter().any(|w| w.as_str().unwrap().contains("148 BPM was not applied")), "unapplied tempo unreported: {warnings:?}");
}

#[test]
fn import_into_a_different_rate_session_is_refused_without_mutation() {
    let f = Fixture::new(&[]);
    let mut s = Session::new("Existing", SampleRate::HZ_48000);
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Keep"));
    let mut e = Engine::new(s);
    let before = e.session().to_json().unwrap();
    assert!(e.execute("file.import_ptx", &json!({"path": f.ptx})).is_err());
    assert_eq!(e.session().to_json().unwrap(), before);
    assert!(e.undo_label().is_none());
}

#[test]
fn missing_path_is_an_error_not_a_panic() {
    let f = Fixture::new(&[]);
    let mut e = Engine::default();
    assert!(e.execute("file.preview_ptx", &json!({})).is_err());
    assert!(e.execute("file.import_ptx", &json!({})).is_err());
    // A path that does not exist fails the same way.
    let ghost = json!({"path": f.dir.join("ghost.ptx").to_string_lossy()});
    assert!(e.execute("file.preview_ptx", &ghost).is_err());
    assert!(e.execute("file.import_ptx", &ghost).is_err());
}

#[test]
fn hostile_media_names_are_reported_and_do_not_escape_the_roots() {
    // Backslash and dot-dot names are printable, so the container scan keeps them; the engine
    // resolver must refuse them and still import the good files.
    let f = Fixture::build(&["..\\escape.wav", "../outside.wav"], &[]);
    let mut e = Engine::default();
    let out = preview_of(&f, &mut e);
    assert_eq!(out["media_total"], 4);
    assert_eq!(out["media_kept"], 2);
    let warnings = out["warnings"].as_array().unwrap();
    assert!(warnings.iter().any(|w| w.as_str().unwrap().contains("escape.wav")), "hostile name unreported: {warnings:?}");
    let mut engine = Engine::default();
    let report = engine.execute("file.import_ptx", &json!({"path": f.ptx})).unwrap();
    assert_eq!(report["media_kept"], 2);
    assert_eq!(report["sources_merged"], 2, "only the two good files merge");
    assert_eq!(engine.session().tracks.len(), 0);
    assert_eq!(engine.session().sources.len(), 2);
}
