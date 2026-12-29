//! Damaged session files, audio and MIDI files to import, clip group files, track presets and
//! recovery folders are read (or refused) cleanly: no panic, and what they bring in renders to
//! finite samples.

use proptest::prelude::*;
use serde_json::{Value, json};
use soundcraft_engine::{Engine, EngineError, autosave, demo::demo_engine, io};
use soundcraft_time::MAX_POSITION;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Values a damaged file may hold where the writer put another: the ends of each number range,
/// strings that name other places, and values of the wrong kind.
const EDGES: &[&str] = &[
    "0",
    "-1",
    "1",
    "65536",
    "4294967295",
    "9223372036854775807",
    "-9223372036854775808",
    "18446744073709551615",
    "1e300",
    "-1e300",
    "3e38",
    "-3e38",
    "1e-300",
    "0.5",
    "null",
    "true",
    "\"\"",
    "\"../../x.wav\"",
    "\"/x.wav\"",
    "[]",
    "{}",
];

/// JSON pointers to every value in `v`.
fn paths(v: &Value, path: String, out: &mut Vec<String>) {
    out.push(path.clone());
    match v {
        Value::Array(a) => a.iter().enumerate().for_each(|(i, x)| paths(x, format!("{path}/{i}"), out)),
        Value::Object(o) => o.iter().for_each(|(k, x)| paths(x, format!("{path}/{}", k.replace('~', "~0").replace('/', "~1")), out)),
        _ => {}
    }
}

/// One path for each kind of value in `v`: paths that differ only in their place in a list (two
/// notes' pitches) count as one, or the notes would take almost every pick.
fn kinds_of_value(v: &Value) -> Vec<String> {
    let mut all = Vec::new();
    paths(v, String::new(), &mut all);
    let mut seen = HashSet::new();
    all.retain(|p| seen.insert(p.split('/').map(|k| if k.parse::<usize>().is_ok() { "*" } else { k }).collect::<Vec<_>>().join("/")));
    all
}

fn kind(v: &Value) -> u8 {
    match v {
        Value::Number(_) => 0,
        Value::String(_) => 1,
        Value::Bool(_) => 2,
        _ => 3,
    }
}

/// `good` with the values `picks` points at replaced by edge values, written out and then cut to
/// `keep` thousandths of its length (all of it from 1000 up).
pub fn damaged(good: &Value, picks: &[(u32, u8)], keep: u16) -> Vec<u8> {
    let mut all = Vec::new();
    paths(good, String::new(), &mut all);
    damaged_at(good, &all, picks, keep)
}

/// [`damaged`], with `picks` pointing into `all`.
fn damaged_at(good: &Value, all: &[String], picks: &[(u32, u8)], keep: u16) -> Vec<u8> {
    let mut v = good.clone();
    for (at, edge) in picks {
        let p = all[*at as usize % all.len()].clone();
        if let Some(slot) = v.pointer_mut(&p) {
            // Mostly a value of the same kind, so the file still parses and is read further.
            let same: Vec<&str> = EDGES.iter().copied().filter(|e| kind(&serde_json::from_str(e).unwrap()) == kind(slot)).collect();
            let from = if *edge < 192 && !same.is_empty() { same } else { EDGES.to_vec() };
            *slot = serde_json::from_str(from[usize::from(*edge) % from.len()]).unwrap();
        }
    }
    let mut bytes = v.to_string().into_bytes();
    bytes.truncate(bytes.len() * usize::from(keep.min(1000)) / 1000);
    bytes
}

/// `good` with the bytes `picks` points at replaced, and then cut like [`damaged`]. Half of the
/// picks land in the first 128 bytes, where the headers are.
fn damaged_bytes(good: &[u8], picks: &[(u32, u8)], keep: u16) -> Vec<u8> {
    let mut bytes = good.to_vec();
    for (at, value) in picks {
        let end = if at % 2 == 0 { bytes.len().min(128) } else { bytes.len() };
        bytes[(at / 2) as usize % end] = *value;
    }
    bytes.truncate(bytes.len() * usize::from(keep.min(1000)) / 1000);
    bytes
}

/// A tenth of a second of stereo sine, in the format the engine writes for `ext`.
fn audio_file(ext: &str) -> Vec<u8> {
    let tone: Vec<f32> = (0..4_800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone.clone(), tone] };
    craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::encode_format_for(ext).unwrap())).unwrap()
}

const AUDIO_READERS: [&str; 3] = ["file.import_audio", "mix.sampler_load", "mix.impulse_load"];

/// A session with an instrument track that plays a note, so its Sampler and the Convolution Reverb in slot a are heard.
fn keys_engine() -> Engine {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument", "name": "Keys", "instrument": "subtractive_synth"})).unwrap();
    let clip = e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "length": 96_000})).unwrap()["clip"].clone();
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 960, "velocity": 100})).unwrap();
    e.execute("mix.insert", &json!({"track": "Keys", "plugin": "ir_reverb", "slot": "a"})).unwrap();
    // All wet, so that a loaded response that gives nothing is silent and not the synth's dry signal.
    e.execute("mix.insert_param", &json!({"track": "Keys", "slot": "a", "param": "mix", "value": 100.0})).unwrap();
    e
}

/// Reads the audio file with one of [`AUDIO_READERS`]. Import Audio makes a track of its own.
fn read_audio(e: &mut Engine, command: &str, path: &Path) -> Result<Value, EngineError> {
    match command {
        "file.import_audio" => e.execute(command, &json!({"path": path})),
        _ => e.execute(command, &json!({"path": path, "track": "Keys", "slot": "a"})),
    }
}

/// Without this, the audio sweep would pass with a command that refuses every file or whose audio is not heard.
#[test]
fn whole_audio_files_are_read_and_heard() {
    let render = |e: &Engine| soundcraft_mix::render_range(e.session(), soundcraft_time::Range::new(0, 48_000), 512);
    let before = render(&keys_engine());
    let dir = scratch("whole");
    for ext in craft_audio::ENCODE_EXTENSIONS {
        let path = dir.path().join(format!("whole.{ext}"));
        std::fs::write(&path, audio_file(ext)).unwrap();
        for command in AUDIO_READERS {
            let mut e = keys_engine();
            let read = read_audio(&mut e, command, &path);
            assert!(read.is_ok(), "{ext}, {command}: {read:?}");
            let heard = render(&e);
            assert!(heard != before, "{ext}, {command}: the file is not heard");
            // The Sampler replaces the synth, so a file read as silence would also differ from `before`.
            assert!(heard.iter().flatten().any(|x| *x != 0.0), "{ext}, {command}: the file is read as silence");
        }
    }
}

/// A scratch folder, removed when the guard drops, also when a case fails.
pub fn scratch(tag: &str) -> TempDir {
    tempfile::Builder::new().prefix(&format!("soundcraft-hostile-{tag}-")).tempdir().unwrap()
}

pub fn clip_ids(e: &Engine) -> HashSet<u64> {
    e.session().tracks.iter().flat_map(|t| t.clips()).map(|c| c.id.0).collect()
}

/// The first 4 s, and 4 s from the start of each clip not in `before`: a damaged start can place
/// what was brought in far past the first window.
pub fn renders_finite(e: &Engine, before: &HashSet<u64>) -> bool {
    renders_finite_for(e, before, 4 * 48_000)
}

fn renders_finite_for(e: &Engine, before: &HashSet<u64>, frames: i64) -> bool {
    let mut from = vec![0];
    from.extend(e.session().tracks.iter().flat_map(|t| t.clips()).filter(|c| !before.contains(&c.id.0)).map(|c| c.start));
    from.sort_unstable();
    from.dedup();
    from.into_iter().all(|at| {
        let out = soundcraft_mix::render_range(e.session(), soundcraft_time::Range::new(at, at.saturating_add(frames)), 512);
        // An empty render would pass as finite: a clip at `i64::MAX` gives one.
        !out.is_empty() && out.iter().all(|c| !c.is_empty() && c.iter().all(|x| x.is_finite()))
    })
}

/// The demo session saved in `dir` with its audio.
fn saved_session(dir: &Path) -> Value {
    let path = dir.join("Good.scraft");
    demo_engine().execute("session.save_as", &json!({"path": path})).unwrap();
    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap()
}

/// A clip group file of a clip from each demo track, with its audio folder.
fn clip_group(dir: &Path) -> (PathBuf, Value) {
    let mut e = demo_engine();
    let clips: Vec<u64> = e.session().tracks.iter().filter_map(|t| t.clips().first()).map(|c| c.id.0).collect();
    let path = dir.join("group.scgrp");
    e.execute("file.export_clip_groups", &json!({"path": path, "clips": clips})).unwrap();
    let good = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    (path, good)
}

fn track_preset(dir: &Path) -> Value {
    let mut e = demo_engine();
    let track = e.session().tracks.iter().find(|t| t.instrument.is_some()).map(|t| t.id.0).unwrap();
    let path = dir.join("track.json");
    e.execute("track.save_preset", &json!({"path": path, "track": track})).unwrap();
    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap()
}

/// An autosave folder under `root` left by a crash during a recording, with its take file.
pub fn crashed_recording(root: &Path) -> (PathBuf, Value, PathBuf, Vec<u8>) {
    let (session, plan, take, take_bytes) = recording_parts(root);
    write_checkpoint(root, &session, plan.clone());
    let dir = autosave::leftovers(root)[0].dir.clone();
    (dir, plan, take, take_bytes)
}

/// Prepare the session and take without publishing the plan yet.
fn recording_parts(root: &Path) -> (Engine, Value, PathBuf, Vec<u8>) {
    let mut e = Engine::default();
    let track = e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap();
    let take = root.join(io::sanitize_name(&e.session().name)).join("Audio Files/Vox_01.wav");
    std::fs::create_dir_all(take.parent().unwrap()).unwrap();
    let audio: Vec<u8> = (0..960).flat_map(|i| (i as f32 / 1000.0).to_le_bytes()).collect();
    let take_bytes = [craft_audio::wav_float_header(48_000, 2, 100).unwrap(), audio].concat();
    let plan = json!({"start": 48_000, "pass": 0, "punch": {"start": 0, "end": 96_000}, "rate": 48_000,
        "takes": [{"track": track, "path": take, "channels": 2}]});
    (e, plan, take, take_bytes)
}

// A numbered checkpoint covers the plan with its checksum. Put the damaged
// values in the checkpoint itself so recovery has to validate them.
fn write_checkpoint(root: &Path, e: &Engine, plan: Value) {
    let w = autosave::Autosaver::new(root.to_path_buf());
    w.write(e.session_arc(), None, Some(serde_json::from_value(plan).unwrap()));
    w.flush().unwrap();
}

pub fn picks() -> impl Strategy<Value = Vec<(u32, u8)>> {
    proptest::collection::vec((any::<u32>(), any::<u8>()), 0..5)
}

#[test]
fn a_damaged_recording_start_is_recovered_onto_the_timeline() {
    // The session is recovered; a take whose start is off the timeline is reported, not placed.
    for start in [i64::MIN, -MAX_POSITION - 1, MAX_POSITION + 1, i64::MAX] {
        let base = scratch("start");
        let root = base.path().join("Autosave");
        let (session, mut plan, take, take_bytes) = recording_parts(&root);
        plan["start"] = json!(start);
        plan["punch"] = Value::Null;
        write_checkpoint(&root, &session, plan);
        std::fs::write(&take, &take_bytes).unwrap();
        let mut e = Engine::default();
        let skipped = autosave::recover(&mut e, &autosave::leftovers(&root)[0]).unwrap();
        assert!(skipped.iter().any(|s| s.contains("Vox_01.wav")), "{start}: the skipped take is reported: {skipped:?}");
        assert!(clip_ids(&e).is_empty(), "{start}: nothing is placed");
        assert_eq!(std::fs::read(&take).unwrap(), take_bytes, "{start}");
        assert!(renders_finite(&e, &HashSet::new()));
    }
}

#[test]
fn a_recording_start_at_either_end_of_the_timeline_is_still_placed() {
    for start in [-MAX_POSITION, MAX_POSITION] {
        let base = scratch("end");
        let root = base.path().join("Autosave");
        let (session, mut plan, take, take_bytes) = recording_parts(&root);
        plan["start"] = json!(start);
        plan["punch"] = Value::Null;
        write_checkpoint(&root, &session, plan);
        std::fs::write(&take, &take_bytes).unwrap();
        let mut e = Engine::default();
        let skipped = autosave::recover(&mut e, &autosave::leftovers(&root)[0]).unwrap();
        let starts: Vec<i64> = e.session().tracks.iter().flat_map(|t| t.clips()).map(|c| c.start).collect();
        assert_eq!(starts, [start], "{start}: {skipped:?}");
    }
}

#[test]
fn a_take_with_an_impossible_channel_count_is_left_as_it_was() {
    let base = scratch("channels");
    let root = base.path().join("Autosave");
    let (session, mut plan, take, take_bytes) = recording_parts(&root);
    plan["takes"][0]["channels"] = json!(usize::MAX);
    write_checkpoint(&root, &session, plan);
    std::fs::write(&take, &take_bytes).unwrap();
    let mut e = Engine::default();
    let skipped = autosave::recover(&mut e, &autosave::leftovers(&root)[0]).unwrap();
    assert!(skipped.iter().any(|s| s.contains("Vox_01.wav")), "the skipped take is reported: {skipped:?}");
    assert_eq!(std::fs::read(&take).unwrap(), take_bytes);
}

#[test]
fn a_damaged_view_opens_in_the_range_the_view_commands_keep() {
    let dir = scratch("view");
    let good = saved_session(dir.path());
    let path = dir.path().join("Damaged.scraft");
    for (key, value, cmd, param) in [
        ("samples_per_px", json!(1e300), "view.zoom_set", "samples_per_px"),
        ("samples_per_px", json!(1e-300), "view.zoom_set", "samples_per_px"),
        ("waveform_zoom", json!(3e38), "view.waveform_zoom", "value"),
        ("waveform_zoom", json!(-1.0), "view.waveform_zoom", "value"),
        ("scroll", json!(i64::MIN), "view.scroll", "to"),
    ] {
        let mut v = good.clone();
        v["edit"]["zoom"][key] = value.clone();
        std::fs::write(&path, v.to_string()).unwrap();
        let mut e = Engine::default();
        e.execute("session.open", &json!({"path": path})).unwrap();
        // Setting what is already there changes nothing, unless the command would not allow it.
        let opened = serde_json::to_value(e.session().edit.zoom).unwrap();
        e.execute(cmd, &json!({param: opened[key]})).unwrap();
        assert_eq!(serde_json::to_value(e.session().edit.zoom).unwrap(), opened, "{key} = {value}");
    }
}

/// The commands that read a session file: Open, Import Session Data, New from a template and the list of
/// templates. One that opens also saves and opens again as it was.
#[test]
fn damaged_session_files_open_or_fail_cleanly() {
    let dir = scratch("session");
    let good = saved_session(dir.path());
    let all = kinds_of_value(&good);
    let (path, again) = (dir.path().join("Damaged.scraft"), dir.path().join("Again.scraft"));
    // Every clip is new here, so a short stretch of each keeps this quick.
    let finite = |e: &Engine| renders_finite_for(e, &HashSet::new(), 1024);
    proptest!(ProptestConfig::with_cases(64), |(picks in picks(), keep in 960u16..1400)| {
        std::fs::write(&path, damaged_at(&good, &all, &picks, keep)).unwrap();
        let mut e = Engine::default();
        let before = e.session().clone();
        let opened = e.execute("session.open", &json!({"path": path}));
        prop_assert!(!matches!(opened, Err(EngineError::Internal(..))), "{opened:?}");
        if opened.is_ok() {
            prop_assert!(finite(&e));
            e.execute("session.save_as", &json!({"path": again, "replace": true})).unwrap();
            let mut r = Engine::default();
            r.execute("session.open", &json!({"path": again})).unwrap();
            prop_assert_eq!(&r.session().tracks, &e.session().tracks);
        } else {
            prop_assert!(*e.session() == before, "a refused file leaves the open session alone");
        }
        for (cmd, params) in [
            ("file.import_session_data", json!({"path": path})),
            ("session.new", json!({"template": path})),
            ("session.templates", json!({"folder": dir.path()})),
        ] {
            let mut e = Engine::default();
            let read = e.execute(cmd, &params);
            prop_assert!(!matches!(read, Err(EngineError::Internal(..))), "{cmd}: {read:?}");
            // Listing templates opens none of them.
            if read.is_ok() && cmd != "session.templates" {
                prop_assert!(finite(&e), "{cmd}");
            }
        }
    });
}

/// A small `.zip` with an amp file and a response in a folder, one of them deflated.
fn capture_pack() -> Vec<u8> {
    use std::io::Write as _;
    use zip::{CompressionMethod, write::SimpleFileOptions};
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data, method) in [
        ("Pack/Amp.nam", AMP_FILES[0].as_bytes().to_vec(), CompressionMethod::Deflated),
        ("Pack/Cab.wav", audio_file("wav").into_iter().take(4_000).collect(), CompressionMethod::Stored),
    ] {
        zip.start_file(name, SimpleFileOptions::default().compression_method(method)).unwrap();
        zip.write_all(&data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// The smallest amp file of each kind of network. Our own, with made-up weights.
const AMP_FILES: &[&str] = &[
    r#"{"version":"0.5.4","architecture":"Linear","config":{"receptive_field":2,"bias":true},"weights":[0.5,0.25,0.0],"sample_rate":48000,"metadata":{"loudness":-18.0}}"#,
    r#"{"version":"0.5.4","architecture":"LSTM","config":{"input_size":1,"hidden_size":1,"num_layers":1},"weights":[0.9,0.1,0.2,0.0,1.5,0.0,0.3,0.1,0.0,0.1,0.0,0.0,0.0,0.0,0.8,0.0],"sample_rate":44100}"#,
    r#"{"version":"0.5.4","architecture":"WaveNet","config":{"layers":[{"input_size":1,"condition_size":1,"channels":1,"head_size":1,"kernel_size":2,"dilations":[1,2],"activation":"Tanh","gated":false,"head_bias":false}],"head":null,"head_scale":0.5},"weights":[0.5,0.4,0.3,0.1,0.6,0.7,0.0,0.4,0.3,0.1,0.6,0.7,0.0,0.9,0.5],"sample_rate":48000}"#,
];

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, .. ProptestConfig::default() })]

    #[test]
    fn damaged_clip_group_files_import_or_fail_cleanly(picks in picks(), keep in 960u16..1400) {
        let dir = scratch("scgrp");
        let (path, good) = clip_group(dir.path());
        std::fs::write(&path, damaged(&good, &picks, keep)).unwrap();
        let mut e = demo_engine();
        let before = clip_ids(&e);
        let imported = e.execute("file.import_clip_groups", &json!({"path": path, "at": 96_000, "track": "Bass"}));
        // `execute` turns a panic in the command into `Internal`: that is a crash, not a refusal.
        prop_assert!(!matches!(imported, Err(EngineError::Internal(..))), "{imported:?}");
        if imported.is_ok() {
            prop_assert!(renders_finite(&e, &before));
            e.undo();
        }
    }

    #[test]
    fn damaged_track_presets_load_or_fail_cleanly(picks in picks(), keep in 960u16..1400) {
        let dir = scratch("preset");
        let path = dir.path().join("damaged.json");
        std::fs::write(&path, damaged(&track_preset(dir.path()), &picks, keep)).unwrap();
        let mut e = demo_engine();
        let before = clip_ids(&e);
        let tracks: Vec<u64> = e.session().tracks.iter().map(|t| t.id.0).collect();
        let loaded = e.execute("track.load_preset", &json!({"path": path, "tracks": tracks}));
        prop_assert!(!matches!(loaded, Err(EngineError::Internal(..))), "{loaded:?}");
        if loaded.is_ok() {
            prop_assert!(renders_finite(&e, &before));
        }
    }

    /// Amp files are shared online, so what one says of its own size is not to be trusted.
    #[test]
    fn damaged_amp_files_load_or_fail_cleanly(good in proptest::sample::select(AMP_FILES), picks in picks(), keep in 960u16..1400) {
        let dir = scratch("nam");
        let path = dir.path().join("damaged.nam");
        std::fs::write(&path, damaged(&serde_json::from_str(good).unwrap(), &picks, keep)).unwrap();
        let mut e = demo_engine();
        e.execute("mix.insert", &json!({"track": "Bass", "slot": 0, "plugin": "captured_amp"})).unwrap();
        let session = serde_json::to_value(e.session()).unwrap();
        let loaded = e.execute("mix.load_plugin_preset", &json!({"track": "Bass", "slot": 0, "path": path}));
        prop_assert!(!matches!(loaded, Err(EngineError::Internal(..))), "{loaded:?}");
        prop_assert!(loaded.is_ok() || !picks.is_empty() || keep < 1000, "the whole file is refused: {loaded:?}");
        if loaded.is_ok() {
            prop_assert!(renders_finite_for(&e, &clip_ids(&e), 24_000), "{loaded:?}");
            // The mix silences a plugin that fails, so the amp's own track is asked too, where it has sound.
            let bass = e.session().track_by_name("Bass").unwrap();
            let start = bass.clips().first().unwrap().start;
            let alone = soundcraft_mix::render_track_pre_fader(e.session(), bass.id, soundcraft_time::Range::new(start, start + 24_000));
            prop_assert!(alone.failed.is_empty(), "the amp dropped out: {loaded:?}");
        } else {
            prop_assert!(serde_json::to_value(e.session()).unwrap() == session, "refused, but the session changed");
        }
    }

    /// A pack that is refused leaves nothing behind, and one that is taken holds only files that can be listed.
    #[test]
    fn damaged_capture_packs_unpack_or_fail_cleanly(picks in picks(), keep in 900u16..1400) {
        let dir = scratch("pack");
        let (library, path) = (dir.path().join("Captures"), dir.path().join("Pack.zip"));
        std::fs::create_dir(&library).unwrap();
        std::fs::write(&path, damaged_bytes(&capture_pack(), &picks, keep)).unwrap();
        let mut e = Engine::default();
        let added = e.execute("mix.capture_add", &json!({"folder": library, "path": path}));
        prop_assert!(!matches!(added, Err(EngineError::Internal(..))), "{added:?}");
        prop_assert!(added.is_ok() || !picks.is_empty() || keep < 1000, "the whole pack is refused: {added:?}");
        prop_assert!(added.is_ok() || std::fs::read_dir(&library).unwrap().next().is_none(), "refused, but something is there: {added:?}");
        let listed = e.execute("mix.capture_list", &json!({"folder": library}));
        prop_assert!(listed.is_ok(), "{listed:?}");
    }

    #[test]
    fn damaged_audio_files_import_or_fail_cleanly(ext in proptest::sample::select(craft_audio::ENCODE_EXTENSIONS), picks in picks(), keep in 0u16..2000) {
        let dir = scratch("audio");
        let path = dir.path().join(format!("damaged.{ext}"));
        std::fs::write(&path, damaged_bytes(&audio_file(ext), &picks, keep)).unwrap();
        for command in AUDIO_READERS {
            let mut e = keys_engine();
            let session = serde_json::to_value(e.session()).unwrap();
            let read = read_audio(&mut e, command, &path);
            prop_assert!(!matches!(read, Err(EngineError::Internal(..))), "{ext}, {command}: {read:?}");
            if read.is_ok() {
                prop_assert!(renders_finite(&e, &HashSet::new()), "{ext}, {command}: {read:?}");
            } else {
                prop_assert!(serde_json::to_value(e.session()).unwrap() == session, "{ext}, {command}: refused, but the session changed");
            }
        }
    }

    #[test]
    fn damaged_midi_files_import_or_fail_cleanly(picks in picks(), keep in 0u16..2000) {
        let dir = scratch("midi");
        let path = dir.path().join("damaged.mid");
        demo_engine().execute("file.export_midi", &json!({"path": path})).unwrap();
        let good = std::fs::read(&path).unwrap();
        std::fs::write(&path, damaged_bytes(&good, &picks, keep)).unwrap();
        let mut e = demo_engine();
        let before = clip_ids(&e);
        let session = serde_json::to_value(e.session()).unwrap();
        let imported = e.execute("file.import_midi", &json!({"path": path}));
        prop_assert!(!matches!(imported, Err(EngineError::Internal(..))), "{imported:?}");
        prop_assert!(imported.is_ok() || !picks.is_empty() || keep < 1000, "the whole file is refused: {imported:?}");
        if imported.is_ok() {
            prop_assert!(renders_finite(&e, &before), "{imported:?}");
        } else {
            prop_assert!(serde_json::to_value(e.session()).unwrap() == session, "refused, but the session changed");
        }
    }

    /// The recording plan and the take's header are both damaged; the take's path is left alone,
    /// as recovery only ever writes to a take in a folder it records into.
    #[test]
    fn damaged_recovery_folders_recover_or_fail_cleanly(
        picks in picks(),
        keep in 960u16..1400,
        header in proptest::collection::vec((0usize..80, any::<u8>()), 0..2),
        take_keep in 0usize..12_000,
    ) {
        let base = scratch("recovery");
        let root = base.path().join("Autosave");
        let (session, plan, take, mut take_bytes) = recording_parts(&root);
        // Legacy folders can carry arbitrary (even truncated) plan bytes without a checksum.
        let dir = root.join("Legacy autosave");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("lock"), "").unwrap();
        std::fs::write(dir.join("origin"), "").unwrap();
        std::fs::write(dir.join("session.scraft"), session.session().to_json().unwrap()).unwrap();
        let picks: Vec<_> = picks.into_iter().filter(|(at, _)| {
            let mut all = Vec::new();
            paths(&plan, String::new(), &mut all);
            !all[*at as usize % all.len()].ends_with("/path")
        }).collect();
        std::fs::write(dir.join("recording.json"), damaged(&plan, &picks, keep)).unwrap();
        for (at, b) in header {
            take_bytes[at] = b;
        }
        take_bytes.truncate(take_keep);
        std::fs::write(&take, &take_bytes).unwrap();
        if let Some(left) = autosave::leftovers(&root).first() {
            let mut e = Engine::default();
            if autosave::recover(&mut e, left).is_ok() {
                prop_assert!(renders_finite(&e, &HashSet::new()));
            }
        }
    }
}
