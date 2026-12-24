//! The typical test project of the Phase 1 finish lines (#2497, #2880): one realistic 2-minute
//! session built from engine commands, and the checks that run on it in CI.
//!
//! The engine runs in this process, not through the `soundcraft-cli` binary: `run` and `script` read
//! any path, so nothing is gained from a process, and the commands, saving, opening and bouncing are
//! the same code either way.

use std::path::{Path, PathBuf};

use craft_audio::{AudioBuffer, BitDepth, EncodeFormat, EncodeOptions};
use serde_json::{Value, json};
use soundcraft_engine::Engine;

const RATE: u32 = 48_000;
const SECONDS: u32 = 120;

#[derive(Clone, Copy)]
enum Wave {
    Tone,
    Noise,
    Clicks,
}

/// The generated sources, used in turn by the audio tracks: 4 mono, 2 stereo, two of them at 44.1 kHz
/// so that import resamples.
const SOURCES: [(Wave, u32, u16); 6] = [
    (Wave::Tone, 48_000, 1),
    (Wave::Noise, 48_000, 1),
    (Wave::Clicks, 44_100, 1),
    (Wave::Tone, 44_100, 1),
    (Wave::Noise, 48_000, 2),
    (Wave::Tone, 48_000, 2),
];

/// A deterministic noise sample in [-1, 1), so every machine builds the same audio.
fn noise(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (*seed >> 8) as f32 / 8_388_608.0 - 1.0
}

fn make_audio(wave: Wave, rate: u32, channels: u16) -> AudioBuffer {
    let mut buf = AudioBuffer::new(rate, channels, (rate * SECONDS) as usize);
    let mut seed = 1;
    for (c, channel) in buf.channels.iter_mut().enumerate() {
        let hz = 220.0 * (c + 1) as f64;
        for (i, x) in channel.iter_mut().enumerate() {
            *x = match wave {
                Wave::Tone => 0.2 * (std::f64::consts::TAU * hz * i as f64 / f64::from(rate)).sin() as f32,
                Wave::Noise => 0.2 * noise(&mut seed),
                // A short decaying burst every half second.
                Wave::Clicks => match i % (rate as usize / 2) {
                    k @ 0..64 => 0.5 * (1.0 - k as f32 / 64.0),
                    _ => 0.0,
                },
            };
        }
    }
    buf
}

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

/// Runs one engine command; the project is built from commands only.
fn run(e: &mut Engine, id: &str, params: Value) -> Value {
    e.execute(id, &params).unwrap_or_else(|err| panic!("{id} {params}: {err}"))
}

fn id_at(v: &Value, pointer: &str) -> u64 {
    v.pointer(pointer).and_then(Value::as_u64).unwrap_or_else(|| panic!("no id at {pointer} in {v}"))
}

fn seconds(s: u32) -> Value {
    json!({"seconds": s})
}

/// Slow on purpose (a few seconds in a debug build): the project is the 2-minute, 10-track one of #2880.
///
/// Builds the typical project in `dir` (which also receives the generated source files): one audio
/// track per entry of `audio_tracks` (at least 2; 6 gives the 10-track project of #2880), two MIDI
/// tracks, an aux with a plate reverb, and a folder holding the last two audio tracks.
fn build(dir: &Path, audio_tracks: usize) -> Engine {
    let mut e = Engine::default();
    run(&mut e, "session.new", json!({"name": "Typical", "sample_rate": RATE}));
    let mut audio = Vec::new();
    for i in 0..audio_tracks {
        let k = i % SOURCES.len();
        let (wave, rate, channels) = SOURCES[k];
        let path = dir.join(format!("source-{k}.wav"));
        if !path.exists() {
            let opts = EncodeOptions::new(EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
            std::fs::write(&path, craft_audio::encode(&make_audio(wave, rate, channels), &opts).unwrap()).unwrap();
        }
        let r = run(&mut e, "file.import_audio", json!({"path": path}));
        let (track, clip) = (id_at(&r, "/imported/0/track"), id_at(&r, "/imported/0/clip"));
        run(&mut e, "mix.volume", json!({"tracks": [track], "db": -9}));
        audio.push((track, clip));
    }
    let (first, second) = (audio[0], audio[1]);
    run(&mut e, "mix.insert", json!({"track": first.0, "slot": 0, "plugin": "cleanq"}));
    run(&mut e, "mix.insert", json!({"track": second.0, "slot": 0, "plugin": "compressor"}));
    run(&mut e, "clip.gain", json!({"clip": first.1, "db": -3}));
    run(&mut e, "edit.fades_create", json!({"clip": first.1, "side": "in", "length": RATE}));
    for (at, db) in [(0, -20), (30, -9), (90, -9), (120, -20)] {
        run(&mut e, "automation.set_point", json!({"track": second.0, "param": "volume", "at": seconds(at), "value": db}));
    }

    // (name, instrument, first pitches, ticks between notes, notes): a note every two quarters for the
    // synth and every quarter for the drums, over 100 s.
    for (name, plugin, pitches, step, notes) in
        [("Synth", "subtractive_synth", &[48, 52, 55, 60][..], 1920, 100), ("Drums", "drum_synth", &[36, 42, 38, 42][..], 960, 200)]
    {
        let track = id_at(&run(&mut e, "track.new", json!({"kind": "instrument", "name": name})), "/tracks/0");
        run(&mut e, "mix.instrument", json!({"track": track, "plugin": plugin}));
        run(&mut e, "mix.volume", json!({"tracks": [track], "db": -12}));
        let clip = id_at(&run(&mut e, "midi.new_clip", json!({"track": track, "start": 0, "end": seconds(SECONDS)})), "/clip");
        for n in 0..notes {
            run(&mut e, "midi.note_add", json!({"clip": clip, "pitch": pitches[n % pitches.len()], "start_ticks": n * step, "length_ticks": 240}));
        }
    }

    let aux = id_at(&run(&mut e, "track.new", json!({"kind": "aux", "name": "Plate"})), "/tracks/0");
    run(&mut e, "track.input", json!({"tracks": [aux], "input": "Plate"}));
    run(&mut e, "mix.insert", json!({"track": aux, "slot": 0, "plugin": "plate_reverb"}));
    for (track, _) in [first, second] {
        run(&mut e, "mix.send", json!({"track": track, "bus": "Plate", "level_db": -12}));
    }

    let last_two: Vec<u64> = audio[audio.len() - 2..].iter().map(|(t, _)| *t).collect();
    run(&mut e, "track.move_to_new_folder", json!({"tracks": last_two, "name": "Folder"}));
    for (name, at) in [("Verse", 30), ("Chorus", 60), ("Outro", 90)] {
        run(&mut e, "markers.add", json!({"name": name, "at": seconds(at)}));
    }
    e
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
    let mut e = build(&dir, 6);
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

/// Step 2: the float bounce has audio, keeps headroom, has the length set, and repeats bit for bit.
#[test]
fn step2_float_bounce_is_audible_within_headroom_and_repeatable() {
    let dir = scratch("step2");
    let mut e = build(&dir, 6);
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
    let mut e = build(&dir, 6);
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
#[cfg(windows)]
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
// Windows only: `session.save` replaces the file by renaming a temp file over it, and on Unix a rename
// ignores the read-only bit, so there the save succeeds and replaces the file (found by this test on Linux).
#[cfg(windows)]
#[test]
fn step4_failed_save_over_a_read_only_file_keeps_the_old_file() {
    let dir = scratch("step4-save");
    let mut e = build(&dir, 6);
    let file = dir.join("typical.scraft");
    save(&mut e, &file);
    run(&mut e, "markers.add", json!({"name": "Late edit", "at": seconds(1)}));
    let before = std::fs::read(&file).unwrap();
    let result = read_only(&file, || e.execute("session.save", &json!({"path": file, "replace": true})));
    assert!(is_refused(&result), "saving over a read-only session file: expected an error, got {result:?}");
    assert!(std::fs::read(&file).unwrap() == before, "the read-only session file changed");
}

/// Step 4, export: a bounce that cannot write fails and leaves the old file as it was.
// Windows only, for the same reason: the bounce also replaces the file by a rename (found on Linux).
#[cfg(windows)]
#[test]
fn step4_failed_export_over_a_read_only_file_keeps_the_old_file() {
    let dir = scratch("step4-export");
    let mut e = build(&dir, 6);
    let wav = dir.join("mix.wav");
    bounce(&mut e, &wav, 1).unwrap();
    let before = std::fs::read(&wav).unwrap();
    let result = read_only(&wav, || bounce(&mut e, &wav, 2));
    assert!(is_refused(&result), "bouncing over a read-only file: expected an error, got {result:?}");
    assert!(std::fs::read(&wav).unwrap() == before, "the read-only bounce file changed");
}
