//! The typical test project of the Phase 1 finish lines (#2497, #2880): one realistic 2-minute
//! session built from engine commands, and the checks that run on it in CI.
//!
//! The engine runs in this process, not through the `soundcraft-cli` binary: `run` and `script` read
//! any path, so nothing is gained from a process, and the commands, saving, opening and bouncing are
//! the same code either way.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use soundcraft_engine::Engine;

use crate::typical_session::{RATE, SECONDS, build, id_at, run, seconds};

/// A scratch folder that is removed when it goes out of scope, also when a test panics. Declare it
/// before the engines, so they are dropped (and their audio files closed) first.
struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let dir = std::env::temp_dir().join(format!("sc-typical-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir)
}

/// The full inspection plus every clip's own inspection (the session view counts a MIDI clip's notes,
/// the clip view lists them) and the document as it is stored (only there is a track's folder), without
/// what saving and opening change on purpose.
fn inspect(e: &mut Engine) -> Value {
    let mut v = run(e, "session.inspect", json!({"detail": "full"}));
    let clips: Vec<u64> = v["tracks"].as_array().unwrap().iter().flat_map(|t| t["clips"].as_array().unwrap()).map(|c| id_at(c, "/id")).collect();
    v["clip_details"] = Value::Array(clips.iter().map(|clip| run(e, "clip.inspect", json!({"clip": clip}))).collect());
    for key in ["path", "dirty", "undo", "redo"] {
        v.as_object_mut().unwrap().remove(key);
    }
    v["document"] = serde_json::to_value(e.session()).unwrap();
    v
}

fn open(path: &Path) -> (Engine, Result<Value, soundcraft_engine::EngineError>) {
    let mut e = Engine::default();
    let result = e.execute("session.open", &json!({"path": path}));
    (e, result)
}

fn save(e: &mut Engine, path: &Path) {
    run(e, "session.save", json!({"path": path, "replace": true}));
}

/// True for a command that returned an error. `Engine::execute` turns a panic into `Internal`, which
/// is a crash, not an error the user can act on.
fn is_refused<T>(result: &Result<T, soundcraft_engine::EngineError>) -> bool {
    matches!(result, Err(err) if !matches!(err, soundcraft_engine::EngineError::Internal(..)))
}

fn bounce(e: &mut Engine, path: &Path, end: u32) -> Result<Value, soundcraft_engine::EngineError> {
    // `replace`: step 4 has to reach the read-only file, not the refusal to replace an existing one.
    let params = json!({"path": path, "bit_depth": "32f", "dither": false, "start": 0, "end": seconds(end), "replace": true});
    e.execute("file.bounce_mix", &params)
}

/// Step 1: every edit is there after saving and after opening the saved file.
#[test]
fn step1_build_save_and_reopen_keeps_every_edit() {
    let dir = scratch("step1");
    let mut e = build(&dir, 10);
    let mut built = inspect(&mut e);
    assert_eq!(built["tracks"].as_array().unwrap().len(), 10);
    assert_eq!(built["sample_rate"], RATE);
    let file = dir.join("typical.scraft");
    save(&mut e, &file);
    let saved = inspect(&mut e);
    // Saving names the session after its file and moves the sources into `Audio Files`; nothing else changes.
    // A long import plays from its original file until then, and `reference` is how that file is recognized.
    let mut kept = saved.clone();
    for v in [&mut built, &mut kept] {
        for key in ["name", "sources"] {
            v.as_object_mut().unwrap().remove(key);
        }
        let document = v["document"].as_object_mut().unwrap();
        document.remove("name");
        for source in document["sources"].as_array_mut().unwrap() {
            for key in ["path", "unsaved", "reference"] {
                source.as_object_mut().unwrap().remove(key);
            }
        }
    }
    assert_eq!(kept, built, "saving changed the session");
    let (mut reopened, result) = open(&file);
    let missing = result.unwrap();
    assert_eq!(missing["missing"], json!([]));
    assert_eq!(inspect(&mut reopened), saved);
    // Long audio is streamed from its file; on Windows the folder cannot go while it is open.
    drop((e, reopened));
}

/// The big project (the 100-track one with fewer tracks): each audio track has a file of its own and
/// its own inserts, and sends to both returns. Without that load it plays fine on any computer.
#[test]
fn big_project_gives_each_audio_track_its_own_file_inserts_and_sends() {
    let dir = scratch("big");
    let mut e = build(&dir, 12);
    let session = run(&mut e, "session.inspect", json!({"detail": "full"}));
    let tracks = session["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 12);
    let audio: Vec<&Value> = tracks.iter().filter(|t| t["kind"] == "audio").collect();
    let mut files: Vec<Vec<u8>> = (0..audio.len()).map(|i| std::fs::read(dir.join(format!("source-{i}.wav"))).unwrap()).collect();
    files.sort();
    files.dedup();
    assert_eq!(files.len(), audio.len(), "two tracks play the same audio");
    for track in audio {
        assert!(track["inserts"].as_array().unwrap().len() >= 3, "too few inserts: {track}");
        assert_eq!(track["sends"].as_array().unwrap().len(), 2, "not on both returns: {track}");
    }
}

/// Step 2: the float bounce has audio, keeps headroom, has the length set, and repeats bit for bit.
#[test]
fn step2_float_bounce_is_audible_within_headroom_and_repeatable() {
    let dir = scratch("step2");
    let mut e = build(&dir, 10);
    let (first, second) = (dir.join("first.wav"), dir.join("second.wav"));
    bounce(&mut e, &first, SECONDS).unwrap();
    bounce(&mut e, &second, SECONDS).unwrap();
    let bytes = std::fs::read(&first).unwrap();
    let (_, mix) = craft_audio::decode(&bytes, None).unwrap();
    assert_eq!(mix.frames(), (RATE * SECONDS) as usize);
    assert!(mix.peak() > 0.01, "silent bounce, peak {}", mix.peak());
    assert!(mix.peak() <= 1.0, "peak {} is above 0 dBFS", mix.peak());
    assert!(bytes == std::fs::read(&second).unwrap(), "a second bounce of the same session differs");
}

/// Replaces `path` with `bytes`, runs `f`, and puts the original bytes back.
fn with_bytes<R>(path: &Path, bytes: &[u8], f: impl FnOnce() -> R) -> R {
    let original = std::fs::read(path).unwrap();
    std::fs::write(path, bytes).unwrap();
    let result = f();
    std::fs::write(path, original).unwrap();
    result
}

/// Step 3: a cut-short or scrambled session or audio file gives an error, not a crash. A damaged
/// audio file is reported as missing media: the session still opens, without that audio.
#[test]
fn step3_damaged_session_and_audio_file_report_an_error() {
    let dir = scratch("step3");
    let mut e = build(&dir, 10);
    let file = dir.join("typical.scraft");
    save(&mut e, &file);
    let audio = std::fs::read_dir(dir.join("Audio Files")).unwrap().map(|f| f.unwrap().path()).min().unwrap();

    let session = std::fs::read(&file).unwrap();
    let wav = std::fs::read(&audio).unwrap();
    let flipped = |bytes: &[u8]| -> Vec<u8> { bytes.iter().enumerate().map(|(i, b)| if i < 64 { !b } else { *b }).collect() };
    for (name, damaged) in [("cut short", session[..session.len() / 2].to_vec()), ("flipped", flipped(&session))] {
        let (_, result) = with_bytes(&file, &damaged, || open(&file));
        assert!(is_refused(&result), "session {name}: expected an error, got {result:?}");
    }
    // Inside the header, so the decoder cannot read the cut file as a shorter one.
    // An entry is the file's path alone, or the path then `: ` and the reason. A bare substring could
    // also match a parent folder with the same name. The engine reports the path as it resolves the
    // stored one (`.` and `..` of the temp folder folded), so the expected text is resolved the same way.
    let stored = format!("Audio Files/{}", audio.file_name().unwrap().to_str().unwrap());
    let reported = soundcraft_engine::io::stored_path(&stored, &file).unwrap().display().to_string();
    for (name, damaged) in [("cut short", wav[..20].to_vec()), ("flipped", flipped(&wav))] {
        let (_, result) = with_bytes(&audio, &damaged, || open(&file));
        let missing = &result.unwrap()["missing"];
        let named = missing
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m.as_str().is_some_and(|m| m == reported || m.strip_prefix(&reported).is_some_and(|rest| rest.starts_with(": "))));
        assert!(named, "audio {name}: {reported} not reported as missing: {missing}");
    }
}

/// Runs `f` with `path` read-only, and makes it writable again.
fn read_only<R>(path: &Path, f: impl FnOnce() -> R) -> R {
    let original = std::fs::metadata(path).unwrap().permissions();
    let mut locked = original.clone();
    locked.set_readonly(true);
    std::fs::set_permissions(path, locked).unwrap();
    let result = f();
    std::fs::set_permissions(path, original).unwrap();
    result
}

/// Step 4, save: a save that cannot write fails and leaves the old file as it was.
#[test]
fn step4_failed_save_over_a_read_only_file_keeps_the_old_file() {
    let dir = scratch("step4-save");
    let mut e = build(&dir, 10);
    let file = dir.join("typical.scraft");
    save(&mut e, &file);
    run(&mut e, "markers.add", json!({"name": "Late edit", "at": seconds(1)}));
    let before = std::fs::read(&file).unwrap();
    let result = read_only(&file, || e.execute("session.save", &json!({"path": file, "replace": true})));
    assert!(is_refused(&result), "saving over a read-only session file: expected an error, got {result:?}");
    assert!(std::fs::read(&file).unwrap() == before, "the read-only session file changed");
}

/// Step 4, export: a bounce that cannot write fails and leaves the old file as it was.
#[test]
fn step4_failed_export_over_a_read_only_file_keeps_the_old_file() {
    let dir = scratch("step4-export");
    let mut e = build(&dir, 10);
    let wav = dir.join("mix.wav");
    bounce(&mut e, &wav, 1).unwrap();
    let before = std::fs::read(&wav).unwrap();
    let result = read_only(&wav, || bounce(&mut e, &wav, 2));
    assert!(is_refused(&result), "bouncing over a read-only file: expected an error, got {result:?}");
    assert!(std::fs::read(&wav).unwrap() == before, "the read-only bounce file changed");
}
