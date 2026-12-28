//! Damaged movies, CAF recordings, group attribute presets and the notes beside an autosave are read (or refused)
//! cleanly: no panic, a refusal changes nothing, and what they bring in renders to finite samples.

use crate::hostile_files::{clip_ids, crashed_recording, damaged, picks, renders_finite, scratch};
use proptest::prelude::*;
use serde_json::{Value, json};
use soundcraft_engine::{Engine, EngineError, autosave};
use soundcraft_video::synth;
use std::collections::HashSet;
use std::sync::LazyLock;

/// A short movie of each kind the importer reads: MP4 and Matroska with sound, ProRes and Motion JPEG in QuickTime.
static MOVIES: LazyLock<Vec<(&str, Vec<u8>)>> = LazyLock::new(|| {
    let sound: Vec<[i16; 2]> = (0..4_800).map(|i| [(i % 200) as i16 * 100; 2]).collect();
    vec![
        ("mp4", synth::h264_mp4_with_sound(6, 3, &sound).unwrap()),
        ("mkv", synth::h264_mkv(0, Some(0)).unwrap()),
        ("mov", synth::prores_mov(2).unwrap()),
        ("mov", synth::mjpeg_mov(2).unwrap()),
    ]
});

/// A tenth of a second of 16-bit stereo in a CAF file, which SoundCraft reads but does not write.
fn caf() -> Vec<u8> {
    let mut out = b"caff\0\x01\0\0desc".to_vec();
    out.extend_from_slice(&32i64.to_be_bytes());
    out.extend_from_slice(&48_000f64.to_be_bytes());
    out.extend_from_slice(b"lpcm");
    for v in [0u32, 4, 1, 2, 16] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let sound: Vec<u8> = (0..9_600i32).flat_map(|i| ((i % 200) as i16 * 100).to_be_bytes()).collect();
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(sound.len() as i64 + 4).to_be_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&sound);
    out
}

/// `good` with the bytes at `picks` replaced, half of them in the headers at its start and end, cut to `keep`
/// thousandths of its length (all of it from 1000 up).
fn damaged_bytes(good: &[u8], picks: &[(u32, u8)], keep: u16) -> Vec<u8> {
    let mut bytes = good.to_vec();
    let len = bytes.len();
    for (at, value) in picks {
        let place = *at as usize / 4;
        let at = match at % 4 {
            0 => place % len.min(256),
            1 => len - 1 - place % len.min(1024),
            _ => place % len,
        };
        bytes[at] = *value;
    }
    bytes.truncate(len * usize::from(keep.min(1000)) / 1000);
    bytes
}

/// Runs a command that reads a damaged file into an empty session, saves what it brought in and opens it again.
fn read_into_session(command: &str, name: &str, bytes: &[u8]) -> Result<bool, TestCaseError> {
    let dir = scratch("media");
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    let mut e = Engine::default();
    let before = serde_json::to_value(e.session()).unwrap();
    let read = e.execute(command, &json!({"path": path}));
    // `execute` turns a panic in the command into `Internal`: that is a crash, not a refusal.
    prop_assert!(!matches!(read, Err(EngineError::Internal(..))), "{name}: {read:?}");
    if read.is_err() {
        prop_assert!(serde_json::to_value(e.session()).unwrap() == before, "{name}: refused, but the session changed");
        return Ok(false);
    }
    prop_assert!(renders_finite(&e, &HashSet::new()), "{name}: {read:?}");
    if command == "file.import_video" {
        // The picture is drawn from its frames: each is decoded, or refused with an error, never a crash or an empty picture.
        if let Ok(mut movie) = soundcraft_video::Movie::open(bytes.to_vec()) {
            for index in 0..movie.info().frame_count.min(4) {
                if let Ok(frame) = movie.frame(index) {
                    prop_assert!(frame.width > 0 && frame.height > 0, "{name}: frame {index} is empty");
                }
            }
        }
    }
    let saved = dir.path().join("Saved.scraft");
    e.execute("session.save_as", &json!({"path": saved})).unwrap();
    let mut again = Engine::default();
    let opened = again.execute("session.open", &json!({"path": saved}));
    prop_assert!(opened.is_ok(), "{name}: what was imported can't be opened again: {opened:?}");
    prop_assert_eq!(clip_ids(&again), clip_ids(&e));
    Ok(true)
}

/// Without this, the sweeps below would pass with files that are refused whole.
#[test]
fn whole_movies_and_caf_files_are_read() {
    for (ext, movie) in MOVIES.iter() {
        assert!(read_into_session("file.import_video", &format!("whole.{ext}"), movie).unwrap(), "{ext}");
        // The sweeps accept a frame that can't be decoded; an undamaged movie has to open and give its first picture.
        let mut opened = soundcraft_video::Movie::open(movie.to_vec()).unwrap_or_else(|error| panic!("{ext}: {error:?}"));
        let frame = opened.frame(0).unwrap_or_else(|error| panic!("{ext}: first frame: {error:?}"));
        assert!(frame.width > 0 && frame.height > 0, "{ext}: first frame is empty");
        assert_eq!(frame.rgba.len(), frame.width as usize * frame.height as usize * 4, "{ext}: first frame's picture is the wrong size");
    }
    assert!(read_into_session("file.import_audio", "whole.caf", &caf()).unwrap());
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, .. ProptestConfig::default() })]

    #[test]
    fn damaged_movies_import_or_fail_cleanly(movie in 0usize..4, picks in picks(), keep in 0u16..3000) {
        let (ext, good) = &MOVIES[movie];
        read_into_session("file.import_video", &format!("damaged.{ext}"), &damaged_bytes(good, &picks, keep))?;
    }

    #[test]
    fn damaged_caf_files_import_or_fail_cleanly(picks in picks(), keep in 0u16..3000) {
        read_into_session("file.import_audio", "damaged.caf", &damaged_bytes(&caf(), &picks, keep))?;
    }

    #[test]
    fn damaged_group_attribute_presets_load_or_fail_cleanly(picks in picks(), keep in 900u16..1400) {
        let dir = scratch("attributes");
        let path = dir.path().join("preset.json");
        let mut e = Engine::default();
        e.execute("track.group_attributes_save_preset", &json!({"path": path, "name": "Drums", "attributes": ["volume", "mute"]})).unwrap();
        let good: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        std::fs::write(&path, damaged(&good, &picks, keep)).unwrap();
        let loaded = e.execute("track.group_attributes_load_preset", &json!({"path": path}));
        prop_assert!(!matches!(loaded, Err(EngineError::Internal(..))), "{loaded:?}");
        if let Ok(preset) = loaded {
            // What it replies with is what the group commands take.
            let tracks: Vec<Value> = (0..2).map(|_| e.execute("track.new", &json!({})).unwrap()["tracks"][0].clone()).collect();
            let grouped = e.execute("track.group", &json!({"tracks": tracks, "attributes": preset["attributes"]}));
            prop_assert!(grouped.is_ok(), "{preset}: {grouped:?}");
        }
    }

    /// The small files beside an autosave say where its session was and where its takes are. Whatever they hold, the
    /// session and the take of the recording that never finished stay on disk, and the session is still recovered.
    #[test]
    fn damaged_notes_beside_an_autosave_never_cost_the_recording(
        note in proptest::sample::select(vec!["origin", "origin-length", "links", "take-folders.json"]),
        text in prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..64),
            proptest::sample::select(vec!["", "0", "-1", "18446744073709551615", "[]", "[null]", "[\"\"]", "[\"/\"]", "{}", "[{}]", "/", "\0", "../../x.scraft"])
                .prop_map(|s| s.as_bytes().to_vec()),
        ],
    ) {
        let base = scratch("notes");
        let root = base.path().join("Autosave");
        let (dir, _, take, take_bytes) = crashed_recording(&root);
        std::fs::write(&take, &take_bytes).unwrap();
        std::fs::write(dir.join(note), &text).unwrap();
        let session = std::fs::read(dir.join("session.scraft")).unwrap();
        let left = autosave::leftovers(&root);
        prop_assert!(!left.is_empty(), "{note}: the autosave is no longer offered");
        prop_assert_eq!(std::fs::read(dir.join("session.scraft")).unwrap(), session);
        let mut e = Engine::default();
        let recovered = autosave::recover(&mut e, &left[0]);
        prop_assert!(recovered.as_ref().is_ok_and(Vec::is_empty), "{note}: {recovered:?}");
        prop_assert!(!clip_ids(&e).is_empty(), "{note}: the take was not placed");
        prop_assert!(e.session().tracks.iter().any(|t| t.name == "Vox"), "{note}");
        prop_assert!(renders_finite(&e, &HashSet::new()));
        // Recovery completes the header of a take cut off by a crash; its sound stays as it was recorded.
        let kept = std::fs::read(&take).unwrap();
        prop_assert!(kept.len() >= take_bytes.len() && kept.ends_with(&take_bytes[take_bytes.len() - 3840..]), "{note}: the take changed");
    }
}
