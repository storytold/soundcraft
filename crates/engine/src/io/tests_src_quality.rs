//! The Sample Rate Conversion Quality is the engine's own (`setup.src_quality`): every way audio at
//! another rate comes in converts at it, each engine at its own, and processing that changes speed
//! does not follow it.
use crate::{Engine, SrcQuality};
use craft_audio::{AudioBuffer, EncodeOptions};
use serde_json::json;
use soundcraft_dsp::offline::resample_with;
use std::path::{Path, PathBuf};

fn fresh_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sc-src-quality-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Mono 44.1 kHz audio with content near the top of the band, so each quality converts it differently.
fn bright(frames: usize) -> Vec<f32> {
    (0..frames).map(|i| ((i as f32 * 2.9).sin() + (i as f32 * 0.37).sin()) * 0.2).collect()
}

/// `audio` written as a 32-bit float 44.1 kHz file (`ext`: wav or flac).
fn write(dir: &Path, name: &str, audio: &[f32]) -> String {
    let buf = AudioBuffer { sample_rate: 44_100, channels: vec![audio.to_vec()] };
    let opts = if name.ends_with(".flac") {
        EncodeOptions::new(craft_audio::EncodeFormat::Flac)
    } else {
        EncodeOptions::default().with_bit_depth(craft_audio::BitDepth::Float32).with_dither(false)
    };
    let path = dir.join(name);
    std::fs::write(&path, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
    path.to_string_lossy().into_owned()
}

/// The file's audio as decoded, at its own rate.
fn decoded(path: &str) -> Vec<Vec<f32>> {
    let ext = Path::new(path).extension().and_then(std::ffi::OsStr::to_str);
    craft_audio::decode(&std::fs::read(path).unwrap(), ext).unwrap().1.channels
}

/// The file at `path` converted to 48 kHz at `q`: what the engine should hold.
fn expected(path: &str, q: SrcQuality) -> Vec<Vec<f32>> {
    resample_with(&decoded(path), 44_100, 48_000, q)
}

/// The audio a session holds for source `id`, read from disk when it plays from there.
fn held(e: &Engine, id: soundcraft_model::SourceId) -> Vec<Vec<f32>> {
    soundcraft_mix::whole(e.session().pool.get(id).unwrap()).unwrap().buffer.channels.clone()
}

fn last_source(e: &Engine) -> soundcraft_model::SourceId {
    e.session().sources.last().unwrap().id
}

fn engine_at(q: SrcQuality) -> Engine {
    let mut e = Engine::default();
    e.execute("setup.src_quality", &json!({"quality": q.id()})).unwrap();
    e
}

/// Bit-for-bit, without printing whole buffers when they differ.
fn same(a: &[Vec<f32>], b: &[Vec<f32>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.len() == y.len() && x.iter().zip(y).all(|(p, q)| p.to_bits() == q.to_bits()))
}

/// Within float rounding of a file written and read back.
fn close(a: &[Vec<f32>], b: &[Vec<f32>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.len() == y.len() && x.iter().zip(y).all(|(p, q)| (p - q).abs() <= 1e-6))
}

/// `setup.src_quality` reads back the engine's quality and sets any of the five; it refuses any
/// other, and changing it neither modifies the session nor adds an undo step.
#[test]
fn setup_src_quality_sets_the_engine_quality_without_touching_the_session() {
    let mut e = Engine::default();
    assert_eq!(e.src_quality(), SrcQuality::Better);
    assert_eq!(e.execute("setup.src_quality", &json!({})).unwrap()["quality"], "better");
    for q in SrcQuality::ALL {
        assert_eq!(e.execute("setup.src_quality", &json!({"quality": q.id()})).unwrap()["quality"], q.id());
        assert_eq!(e.src_quality(), q);
    }
    for bad in [json!("fastest"), json!(""), json!("Best"), json!(3), json!(null)] {
        let err = e.execute("setup.src_quality", &json!({"quality": bad})).unwrap_err().to_string();
        assert!(err.contains("low, medium, good, better or best"), "{bad}: {err}");
        assert_eq!(e.src_quality(), SrcQuality::Best, "{bad} changed it");
    }
    assert!(!e.is_dirty(), "the session is not modified");
    assert!(!e.can_undo(), "nothing to undo");
    assert!(!e.session().to_json().unwrap().contains("src_quality"), "not saved in the session");
}

/// An import into memory converts at the quality given, exactly as the converter does at it.
#[test]
fn an_import_converts_at_the_quality_given() {
    let dir = fresh_dir("import");
    let wav = write(&dir, "bright.wav", &bright(8_820));
    let at = |q| crate::io::decode_import(&wav, 48_000, q, u64::MAX).unwrap().audio.buffer.channels.clone();
    let (low, best) = (at(SrcQuality::Low), at(SrcQuality::Best));
    assert!(same(&low, &expected(&wav, SrcQuality::Low)));
    assert!(same(&best, &expected(&wav, SrcQuality::Best)));
    assert!(!same(&low, &best), "Low and Best give the same audio");
    // `file.import_audio` takes the engine's.
    for q in [SrcQuality::Low, SrcQuality::Best] {
        let mut e = engine_at(q);
        e.execute("file.import_audio", &json!({"path": wav})).unwrap();
        assert!(same(&held(&e, last_source(&e)), &expected(&wav, q)), "{q:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// An import too long for memory, converted a block at a time into a file, holds what an import
/// into memory gives at the same quality.
#[test]
fn a_streamed_import_converts_at_the_quality_given() {
    let dir = fresh_dir("streamed");
    let flac = write(&dir, "long.flac", &bright(88_200));
    let large = crate::io::LargeImport { dir: dir.join("Audio Files"), owner_only: false, cancel: Default::default(), named: Default::default() };
    let mut streamed = Vec::new();
    for q in [SrcQuality::Low, SrcQuality::Best] {
        let whole = crate::io::decode_import(&flac, 48_000, q, u64::MAX).unwrap();
        let _limit = crate::io::ImportLimit::set(whole.frames() / 2);
        let d = crate::io::decode_import_into(&flac, 48_000, q, u64::MAX, Some(&large)).unwrap();
        assert!(soundcraft_mix::streamed(&d.audio).is_some(), "{q:?}: converted to a file");
        let played = soundcraft_mix::whole(&d.audio).unwrap().buffer.channels.clone();
        assert!(close(&played, &whole.audio.buffer.channels), "{q:?}: the file holds the in-memory import's samples");
        streamed.push(played);
    }
    assert!(!close(&streamed[0], &streamed[1]), "Low and Best streamed the same audio");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A sampler load and a take recorded at another rate convert at the engine's quality.
#[test]
fn a_sampler_load_and_a_recorded_take_convert_at_the_engine_quality() {
    let dir = fresh_dir("sampler-take");
    let wav = write(&dir, "bright.wav", &bright(8_820));
    for q in [SrcQuality::Low, SrcQuality::Best] {
        let mut e = engine_at(q);
        e.execute("track.new", &json!({"kind": "instrument", "format": "stereo"})).unwrap();
        let t = e.session().tracks.last().unwrap().id;
        let r = e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav})).unwrap();
        let src = soundcraft_model::SourceId(r["source"].as_u64().unwrap());
        assert!(same(&held(&e, src), &expected(&wav, q)), "sampler {q:?}");

        let take = dir.join(format!("Take-{}.wav", q.id()));
        std::fs::copy(&wav, &take).unwrap();
        let id = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
        crate::io::add_recording(&mut e, 0, vec![(soundcraft_model::TrackId(id), take)], None);
        assert!(same(&held(&e, last_source(&e)), &expected(&wav, q)), "take {q:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Opening a session whose file is at another rate (one the session links, and one in its own
/// Audio Files folder) converts it at the opening engine's quality.
#[test]
fn opening_a_session_converts_at_the_engine_quality() {
    let dir = fresh_dir("open");
    let wav = write(&dir, "linked.wav", &bright(8_820));
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav, "link": true})).unwrap();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    let scraft = dir.join("Open.scraft");
    crate::io::save_session(&mut e, &scraft.to_string_lossy()).unwrap();
    // The copy saved at the session's rate is replaced by the file at 44.1 kHz.
    let copy = e.session().sources.iter().find(|s| !crate::io::linked(s)).unwrap().path.clone();
    let copy = crate::io::stored_path(&copy, &scraft).unwrap();
    std::fs::copy(&wav, &copy).unwrap();
    for q in [SrcQuality::Low, SrcQuality::Best] {
        let mut back = engine_at(q);
        let missing = crate::io::open_session(&mut back, &scraft).unwrap();
        assert!(missing.is_empty(), "{missing:?}");
        assert_eq!(back.session().sources.len(), 2);
        for src in &back.session().sources {
            assert!(same(&held(&back, src.id), &expected(&wav, q)), "{q:?} {}", src.path);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two engines set to different qualities import the same file on two threads at once: each
/// converts at its own. (With one quality for the whole process, whichever was set last won.)
#[test]
fn two_engines_import_at_their_own_quality_at_once() {
    let dir = fresh_dir("race");
    let wav = write(&dir, "bright.wav", &bright(8_820));
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let run = |q: SrcQuality| {
        let (wav, barrier) = (wav.clone(), barrier.clone());
        std::thread::spawn(move || {
            let mut e = engine_at(q);
            barrier.wait();
            e.execute("file.import_audio", &json!({"path": wav})).unwrap();
            held(&e, last_source(&e))
        })
    };
    let (low, best) = (run(SrcQuality::Low), run(SrcQuality::Best));
    let (low, best) = (low.join().unwrap(), best.join().unwrap());
    assert!(same(&low, &expected(&wav, SrcQuality::Low)), "the Low engine converted at Low");
    assert!(same(&best, &expected(&wav, SrcQuality::Best)), "the Best engine converted at Best");
    let _ = std::fs::remove_dir_all(&dir);
}

/// AudioSuite Varispeed changes speed rather than bringing audio in: it sounds the same whatever
/// the conversion quality.
#[test]
fn varispeed_does_not_follow_the_conversion_quality() {
    let mut out = Vec::new();
    for q in [SrcQuality::Low, SrcQuality::Better, SrcQuality::Best] {
        let mut s = soundcraft_model::Session::default();
        let t = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some("Talk"));
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![bright(9_600)] };
        let src = crate::io::add_source(&mut s, "talk", buf, None, soundcraft_model::FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, soundcraft_model::Clip::audio(id, "Talk", src, 0, 0, 9_600));
        let mut e = Engine::new(s);
        e.set_src_quality(q);
        e.execute("audiosuite.process", &json!({"process": "varispeed", "params": {"speed": 0.8}, "clips": [id.0]})).unwrap();
        out.push(held(&e, last_source(&e)));
    }
    assert!(same(&out[0], &out[1]) && same(&out[1], &out[2]), "Varispeed followed the conversion quality");
}
