//! The built-in Convolution Reverb's impulse response: `mix.impulse_load` decodes an audio file
//! (anything `file.import_audio` reads) into a session source at the session rate and makes it the
//! response the reverb in an insert slot plays; `mix.impulse_clear` takes it away. The source is
//! saved in `Audio Files/` with the session like any other audio, so a session reopens with its
//! rooms. The reverb's own parameters (mix, pre-delay, length, gain) are set with
//! `mix.insert_param`.
//!
//! A true-stereo response, which has the room's answer on both sides to a sound on the left (LL,
//! LR) and to one on the right (RL, RR), is a file of four channels in that order, or a set of four
//! mono files ([`SET`]), which becomes one source of four channels.
use super::{CommandSpec, bad, has_selection, str_param};

use crate::{Engine, EngineError, Result, cmd};
use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_dsp::plugins::convolution::MAX_IMPULSE_SECONDS;
use soundcraft_model::{FileFormat, INSERT_SLOTS, Insert, TrackId};
use std::path::{Path, PathBuf};

const REVERB: &str = "ir_reverb";
const LOAD: &str = "mix.impulse_load";
const CLEAR: &str = "mix.impulse_clear";

/// Largest file decoded for a response (frames × channels): the reverb plays at most its first
/// thirty seconds, and a file is read whole before it is cut. Two minutes of 192 kHz stereo, one of
/// true stereo.
pub(super) const MAX_IMPULSE_VALUES: usize = 192_000 * 120 * 2;

/// Why a longer one is refused.
const TOO_LONG: &str = "too long for an impulse response (at 192 kHz, two minutes of stereo or one of true stereo at most)";

/// What the names of the four mono files of a true-stereo set end in, before the extension, in the
/// order of the response's channels: the side the sound was on, then the side it was heard on.
const SET: [&str; 4] = [".L.L", ".L.R", ".R.L", ".R.R"];

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "mix.impulse_load",
            "Load Impulse Response",
            [],
            None,
            "{track?, slot, path}: the Convolution Reverb in that insert slot plays the audio file as its impulse response (its first 30 s): mono, stereo, or true stereo, which is four channels in the order LL, LR, RL, RR, or any one of four mono files whose names end in .L.L, .L.R, .R.L and .R.R → {track, slot, source, name, frames, channels, sample_rate, files, warning?}",
            has_selection,
            load
        ),
        cmd!(
            "mix.impulse_clear",
            "Clear Impulse Response",
            [],
            None,
            "{track?, slot}: the Convolution Reverb in that insert slot plays no response",
            has_selection,
            clear
        ),
    ]
}

/// The track and slot a command names, which must hold the Convolution Reverb.
pub(super) fn reverb_slot(e: &Engine, cmd: &str, p: &Value) -> Result<(TrackId, usize)> {
    let (t, slot) = super::mix::track_slot(e, p, cmd, INSERT_SLOTS)?;
    let held = e.session().track(t).and_then(|tr| tr.mixer.inserts.get(slot)).and_then(Option::as_ref).map(|i| i.plugin.as_str());
    match held {
        Some(REVERB) => Ok((t, slot)),
        Some(other) => Err(bad(cmd, format!("the slot holds `{other}`, not the Convolution Reverb"))),
        None => Err(bad(cmd, "empty slot: insert the Convolution Reverb first (mix.insert, plugin `ir_reverb`)")),
    }
}

fn reverb_mut<'a>(e: &'a mut Engine, cmd: &str, t: TrackId, slot: usize) -> Result<&'a mut Insert> {
    e.session_mut().track_mut(t).and_then(|tr| tr.mixer.inserts.get_mut(slot)).and_then(Option::as_mut).ok_or_else(|| bad(cmd, "empty slot"))
}

/// A response as its file or files have it.
struct Response {
    name: String,
    format: FileFormat,
    audio: AudioBuffer,
}

/// Reads the audio file at `path` into a session with `room` left for it.
fn read(path: &Path, room: u64) -> Result<Response> {
    let bytes = crate::io::read_file(path)?;
    let name = path.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("Impulse Response").to_string();
    let ext = Path::new(&name).extension().and_then(std::ffi::OsStr::to_str).map(str::to_ascii_lowercase);
    let (file, audio) = crate::io::decode_whole(&bytes, ext.as_deref(), room).map_err(|err| EngineError::Io(format!("{name}: {err}")))?;
    if audio.frames() == 0 || audio.num_channels() == 0 {
        return Err(EngineError::Io(format!("{name}: no audio")));
    }
    Ok(Response { name, format: FileFormat::of(&file), audio })
}

/// A true-stereo set ([`SET`]): its name, and its four files.
pub(super) type Set = (String, [PathBuf; 4]);

/// The set that the file at `path` is one of. `None` for a file with none of the others beside it and
/// for one that isn't mono, whatever its name: each is a response of its own.
pub(super) fn set_of(path: &Path) -> Option<Set> {
    let (stem, ext) = (path.file_stem()?.to_str()?, path.extension()?.to_str()?);
    let room = SET.iter().find_map(|end| stem.strip_suffix(end)).filter(|room| !room.is_empty())?;
    if crate::io::probe_file(path).is_ok_and(|info| info.channels != 1) {
        return None;
    }
    // One of the others may be in another format; one in the format of `path` comes first.
    let files = SET.map(|end| {
        let named = |ext: &str| path.with_file_name(format!("{room}{end}.{ext}"));
        let same = named(ext);
        let other = || craft_audio::DECODE_EXTENSIONS.iter().map(|ext| named(ext)).find(|f| crate::io::file_found(f));
        if same == path || crate::io::file_found(&same) { same } else { other().unwrap_or(same) }
    });
    let beside = files.iter().any(|f| f != path && crate::io::file_found(f));
    beside.then(|| (format!("{room}.{ext}"), files))
}

/// The files `mix.impulse_load` reads when it is given `path`, whether it then takes or refuses them:
/// the four of a true-stereo set, or the file itself.
pub fn impulse_files(path: &Path) -> Vec<PathBuf> {
    set_of(path).map_or_else(|| vec![path.to_path_buf()], |(_, files)| files.to_vec())
}

/// Why a set of which some files are missing is refused. `None` when all four are there.
fn incomplete(files: &[PathBuf; 4]) -> Option<String> {
    let missing: Vec<&str> = files.iter().filter(|f| !crate::io::file_found(f)).filter_map(|f| f.file_name()?.to_str()).collect();
    (!missing.is_empty()).then(|| format!("a true-stereo set has four files, and its folder lacks {}", missing.join(", ")))
}

/// Why the headers of its files say that a set can't be loaded, if they do.
pub(super) fn unfit(files: &[PathBuf; 4]) -> Option<String> {
    let odd = |file: &PathBuf| {
        let channels = crate::io::probe_file(file).ok().filter(|info| info.channels != 1)?.channels;
        Some(format!("{}: {channels} channels; the four files of a true-stereo set are mono", file.file_name()?.to_str()?))
    };
    incomplete(files).or_else(|| files.iter().find_map(odd))
}

/// Reads the four files of a set as one response of four channels, as long as the longest of them, into a
/// session with `room` left for it.
fn read_set(name: String, files: &[PathBuf; 4], room: u64) -> Result<Response> {
    if let Some(why) = incomplete(files) {
        return Err(EngineError::Io(why));
    }
    let mut left = room;
    let mut parts = Vec::with_capacity(files.len());
    for f in files {
        let part = read(f, left)?;
        left = left.saturating_sub(part.audio.channels.iter().map(|c| c.len() as u64).sum());
        parts.push(part);
    }
    let (format, rate) = parts.first().map_or((FileFormat::Wav, 0), |p| (p.format, p.audio.sample_rate));
    if let Some(odd) = parts.iter().find(|p| p.audio.num_channels() != 1 || p.audio.sample_rate != rate) {
        let (n, hz) = (odd.audio.num_channels(), odd.audio.sample_rate);
        return Err(EngineError::Io(format!(
            "{}: {n} channels at {hz} Hz; the four files of a true-stereo set are mono and at one sample rate",
            odd.name
        )));
    }
    let frames = parts.iter().map(|p| p.audio.frames()).max().unwrap_or(0);
    // The shorter files are filled up, so a set can take far more room than what was read.
    let (limit, why) = crate::io::limit_within(room, crate::io::MAX_IMPORT_SAMPLES, TOO_LONG);
    if frames.saturating_mul(files.len()) > limit {
        return Err(EngineError::Io(format!("{name}: {why}")));
    }
    let mut channels: Vec<Vec<f32>> = parts.into_iter().flat_map(|p| p.audio.channels).collect();
    channels.iter_mut().for_each(|c| c.resize(frames, 0.0));
    Ok(Response { name, format, audio: AudioBuffer { sample_rate: rate, channels } })
}

fn load(e: &mut Engine, p: &Value) -> Result<Value> {
    let path = str_param(p, "path").ok_or_else(|| bad(LOAD, "`path` required"))?.to_string();
    let at = reverb_slot(e, LOAD, p)?;
    load_file(e, at, &path, set_of(Path::new(&path)).as_ref(), None)
}

/// Makes the audio file at `path`, or the true-stereo `set` it is one of, the response of the Convolution Reverb
/// in this track and slot, called `called` in the session (without one, the file's or the set's own name).
pub(super) fn load_file(e: &mut Engine, (t, slot): (TrackId, usize), path: &str, set: Option<&Set>, called: Option<&str>) -> Result<Value> {
    // Everything that can fail comes before the session is touched.
    let room = crate::io::remaining_decoded_audio(e.session());
    let (Response { name, format, audio: buf }, files, origin) = match set {
        // No one file holds this audio, so the source names none until the session is saved.
        Some((name, files)) => (read_set(name.clone(), files, room)?, files.iter().map(|f| f.to_string_lossy().into_owned()).collect(), None),
        None => (read(Path::new(path), room)?, vec![path.to_string()], Some(path)),
    };
    let channels = buf.num_channels();
    check_channels(&name, channels)?;
    // Only what the reverb plays counts: it cuts a response at its longest.
    let played = (f64::from(MAX_IMPULSE_SECONDS) * f64::from(buf.sample_rate)) as usize;
    if buf.channels.iter().flat_map(|c| c.iter().take(played)).all(|v| *v == 0.0) {
        return Err(EngineError::Io(format!("{name}: the file is silent, so it is no impulse response")));
    }
    // As for a sampler's sample: a track preset finds the same response by this in a session at another
    // rate. For a set, which no one file holds, it is that of the four files put together.
    let own = super::track_more::file_identity(&buf.channels, buf.sample_rate);
    let (limit, why) = crate::io::limit_within(room, MAX_IMPULSE_VALUES, TOO_LONG);
    let buf =
        crate::io::response_at_rate(buf, e.session().sample_rate.hz(), limit).map_err(|r| EngineError::Io(format!("{name}: {}", r.message(why))))?;
    let s = e.session_mut();
    let src = crate::io::add_source(s, &name, buf, origin, format);
    if let (Some(called), Some(new)) = (called, s.sources.last_mut()) {
        new.name = called.to_string();
    }
    let (frames, rate, stem) = s.source(src).map_or((0, 0, String::new()), |x| (x.frames, x.sample_rate, x.name.clone()));
    let main = soundcraft_mix::main_channels(s);
    let stereo = s.track(t).is_some_and(|tr| soundcraft_mix::strip_processing_format(tr, main).channels() == 2);
    let had = reverb_mut(e, LOAD, t, slot)?.sample.replace(src);
    super::track_more::remember_file_audio(e, src, own);
    if let Some(had) = had {
        super::impulse_library::drop_tried(e, had);
    }
    let mut reply =
        json!({"track": t, "slot": slot, "source": src, "name": stem, "frames": frames, "channels": channels, "sample_rate": rate, "files": files});
    if channels == 4
        && !stereo
        && let Some(o) = reply.as_object_mut()
    {
        o.insert("warning".into(), json!("only a stereo track plays a true-stereo response in full; on this one it is folded down"));
    }
    Ok(reply)
}

/// Refuses a file with a number of channels that the reverb has no use for.
pub(super) fn check_channels(name: &str, channels: u16) -> Result<()> {
    if !matches!(channels, 1 | 2 | 4) {
        return Err(EngineError::Io(format!(
            "{name}: {channels} channels; the Convolution Reverb plays a mono, a stereo or a true-stereo (four-channel) impulse response"
        )));
    }
    Ok(())
}

fn clear(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, slot) = reverb_slot(e, CLEAR, p)?;
    // Nothing to clear: the session is not touched, so no undo step is made and Redo stays.
    let holds = e.session().track(t).and_then(|tr| tr.mixer.inserts.get(slot)).and_then(Option::as_ref).is_some_and(|i| i.sample.is_some());
    if !holds {
        return Ok(json!({"track": t, "slot": slot, "cleared": null}));
    }
    let had = reverb_mut(e, CLEAR, t, slot)?.sample.take();
    Ok(json!({"track": t, "slot": slot, "cleared": had}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use crate::Engine;
    use craft_audio::{AudioBuffer, BitDepth, EncodeOptions};
    use serde_json::json;
    use soundcraft_time::Range;
    use std::path::{Path, PathBuf};

    /// A scratch folder for one test.
    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sc-impulse-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Writes generated audio (no recorded or third-party sound) as a 24-bit WAV.
    fn wav(path: &Path, rate: u32, channels: Vec<Vec<f32>>) {
        let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int24);
        std::fs::write(path, craft_audio::encode(&AudioBuffer { sample_rate: rate, channels }, &opts).unwrap()).unwrap();
    }

    /// `len` samples of silence with a click of `level` at `at`.
    fn click(len: usize, at: usize, level: f32) -> Vec<f32> {
        let mut v = vec![0.0; len];
        v[at] = level;
        v
    }

    /// A session with one mono audio track that plays a click at sample 1000, and the Convolution
    /// Reverb, all wet, in its first insert slot.
    fn clicked(d: &Path) -> (Engine, u64) {
        let dry = d.join("dry.wav");
        wav(&dry, 48_000, vec![click(48_000, 1000, 0.5)]);
        let mut e = Engine::default();
        e.execute("file.import_audio", &json!({"path": dry.to_string_lossy()})).unwrap();
        let t = e.session().tracks.last().unwrap().id.0;
        e.execute("mix.insert", &json!({"track": t, "plugin": "ir_reverb", "slot": 0})).unwrap();
        e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "mix", "value": 100.0})).unwrap();
        (e, t)
    }

    /// Where the loudest sample of the first channel of the first `secs` seconds is.
    fn loudest(e: &Engine, secs: i64) -> (usize, f32) {
        let out = soundcraft_mix::render_range(e.session(), Range::new(0, 48_000 * secs), 512);
        out[0].iter().copied().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap()
    }

    #[test]
    fn a_loaded_response_is_what_the_track_sounds_through_and_undo_takes_it_away() {
        let d = dir("load");
        let (mut e, t) = clicked(&d);
        // No response yet: the reverb lets the track through as it is.
        let (dry_at, dry_level) = loudest(&e, 1);
        assert_eq!(dry_at, 1000);
        // A room that answers once, a quarter of a second late.
        let room = d.join("room.wav");
        wav(&room, 48_000, vec![click(24_000, 12_000, 0.8)]);
        let r = e.execute("mix.impulse_load", &json!({"track": t, "slot": "a", "path": room.to_string_lossy()})).unwrap();
        assert_eq!((r["frames"].as_u64(), r["channels"].as_u64(), r["name"].as_str()), (Some(24_000), Some(1), Some("room")));
        let (at, level) = loudest(&e, 1);
        assert_eq!(at, 13_000, "the click, a quarter of a second later");
        // Whatever level the file was recorded at, a response of one click plays at the track's level.
        assert!((level - dry_level).abs() < 0.01, "{level} against {dry_level}");
        e.execute("mix.impulse_clear", &json!({"track": t, "slot": 0})).unwrap();
        assert_eq!(loudest(&e, 1).0, 1000);
        assert!(e.undo());
        assert_eq!(loudest(&e, 1).0, 13_000, "undoing the clear brings the room back");
        assert!(e.undo());
        assert_eq!(loudest(&e, 1).0, 1000, "undoing the load takes it away");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_response_at_another_rate_keeps_its_timing_and_a_newer_one_replaces_it() {
        let d = dir("rate");
        let (mut e, t) = clicked(&d);
        let room = d.join("room96.wav");
        wav(&room, 96_000, vec![click(48_000, 24_000, 1.0); 2]);
        let r = e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": room.to_string_lossy()})).unwrap();
        assert_eq!((r["sample_rate"].as_u64(), r["channels"].as_u64()), (Some(48_000), Some(2)));
        let at = loudest(&e, 1).0;
        assert!((12_995..=13_005).contains(&at), "{at}");
        let nearer = d.join("nearer.wav");
        wav(&nearer, 48_000, vec![click(4800, 2400, 1.0)]);
        e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": nearer.to_string_lossy()})).unwrap();
        assert_eq!(loudest(&e, 1).0, 3400);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A response that opens with its direct sound, as a trimmed one does, keeps that sound's level against the rest at
    /// every rate, and in a session that is saved and opened again.
    #[test]
    fn a_response_that_opens_with_its_direct_sound_is_as_loud_in_a_session_at_every_rate() {
        let d = dir("level");
        let echo = -0.3;
        // Tone and echo take whole turns of 10 ms, so the echo comes straight off the direct sound.
        let want = 20.0 * ((1.0 + echo) / (1.0f32 + echo * echo).sqrt()).log10();
        for session in [44_100u32, 48_000, 96_000, 192_000] {
            let tone = d.join(format!("tone{session}.wav"));
            wav(&tone, session, vec![(0..session / 5).map(|i| 0.25 * (std::f32::consts::TAU * 1000.0 * i as f32 / session as f32).sin()).collect()]);
            // How loud the second half of the tone is, in dB.
            let level = |e: &Engine| {
                let out = soundcraft_mix::render_range(e.session(), Range::new(0, i64::from(session / 5)), 512);
                let steady = &out[0][session as usize / 10..];
                10.0 * (steady.iter().map(|v| v * v).sum::<f32>() / steady.len() as f32).log10()
            };
            for rate in [44_100u32, 48_000, 96_000] {
                let room = d.join(format!("room{rate}.wav"));
                let mut response = click(rate as usize / 10, 0, 0.9);
                response[rate as usize / 100] = 0.9 * echo;
                wav(&room, rate, vec![response]);
                let mut e = Engine::default();
                e.execute("session.new", &json!({"sample_rate": session})).unwrap();
                e.execute("file.import_audio", &json!({"path": tone.to_string_lossy()})).unwrap();
                let t = e.session().tracks.last().unwrap().id.0;
                let dry = level(&e);
                e.execute("mix.insert", &json!({"track": t, "plugin": "ir_reverb", "slot": 0})).unwrap();
                e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "mix", "value": 100.0})).unwrap();
                e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": room.to_string_lossy()})).unwrap();
                let loaded = level(&e) - dry;
                assert!((loaded - want).abs() < 0.7, "a {rate} Hz response in a session at {session} Hz: {loaded} dB, not {want}");
                let path = d.join(format!("{session}-{rate}.scraft")).to_string_lossy().into_owned();
                e.execute("session.save_as", &json!({"path": path})).unwrap();
                let mut again = Engine::default();
                again.execute("session.open", &json!({"path": path})).unwrap();
                let opened = level(&again) - dry;
                assert!((opened - loaded).abs() < 0.05, "a {rate} Hz response in a session at {session} Hz: {opened} dB once opened, not {loaded}");
            }
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A response converted from another rate keeps its identity when the file is decoded once more and
    /// converted as loading it did, and in a session that is saved and opened again.
    #[test]
    fn a_converted_response_is_still_described_by_a_preset_after_its_session_is_opened_again() {
        let d = dir("preset-converted");
        let room = d.join("room.wav");
        wav(&room, 44_100, vec![click(22_050, 0, 0.8)]);
        let (mut e, t) = clicked(&d);
        e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": room.to_string_lossy()})).unwrap();
        // While the source still names the file at its own rate: what the load remembered, and what
        // finding it again by decoding the file gives, which compares it with the converted response.
        let file = |e: &mut Engine, name: &str| {
            let preset = d.join(name);
            let r = e.execute("track.save_preset", &json!({"path": preset.to_string_lossy(), "track": t})).unwrap();
            assert!(r.get("incomplete_samples").is_none() && r.get("warning").is_none(), "{r}");
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(preset).unwrap()).unwrap()["insert_samples"][0]["file"].clone()
        };
        let remembered = file(&mut e, "remembered.json");
        assert_eq!(remembered["sample_rate"], 44_100, "{remembered}");
        e.file_audio.borrow_mut().clear();
        assert_eq!(file(&mut e, "decoded.json"), remembered);
        let path = d.join("s.scraft").to_string_lossy().into_owned();
        e.execute("session.save_as", &json!({"path": path})).unwrap();
        let mut again = Engine::default();
        again.execute("session.open", &json!({"path": path})).unwrap();
        let preset = d.join("preset.json");
        let r = again.execute("track.save_preset", &json!({"path": preset.to_string_lossy(), "track": t})).unwrap();
        assert!(r.get("incomplete_samples").is_none() && r.get("warning").is_none(), "{r}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn what_is_not_a_response_or_not_a_reverb_is_refused_and_changes_nothing() {
        let d = dir("refuse");
        let (mut e, t) = clicked(&d);
        let sources = e.session().sources.len();
        let silent = d.join("silent.wav");
        wav(&silent, 48_000, vec![vec![0.0; 4800]]);
        let text = d.join("notes.wav");
        std::fs::write(&text, b"not audio").unwrap();
        let load = |e: &mut Engine, p: serde_json::Value| e.execute("mix.impulse_load", &p).unwrap_err().to_string();
        assert!(load(&mut e, json!({"track": t, "slot": 0, "path": silent.to_string_lossy()})).contains("silent"));
        assert!(load(&mut e, json!({"track": t, "slot": 0, "path": text.to_string_lossy()})).contains("notes.wav"));
        // Silent in the thirty seconds the reverb plays: the click at 31 s would never sound.
        let late = d.join("late.wav");
        wav(&late, 8_000, vec![click(8_000 * 32, 8_000 * 31, 0.5)]);
        assert!(load(&mut e, json!({"track": t, "slot": 0, "path": late.to_string_lossy()})).contains("silent"));
        // Neither stereo nor true stereo: the reverb would play the first two channels only.
        let three = d.join("three.wav");
        wav(&three, 48_000, vec![vec![0.0; 480], vec![0.0; 480], click(480, 10, 0.5)]);
        assert!(load(&mut e, json!({"track": t, "slot": 0, "path": three.to_string_lossy()})).contains("3 channels"));
        assert!(load(&mut e, json!({"track": t, "slot": 0})).contains("`path` required"));
        assert!(load(&mut e, json!({"track": t, "slot": 1, "path": silent.to_string_lossy()})).contains("empty slot"));
        e.execute("mix.insert", &json!({"track": t, "plugin": "gain", "slot": 1})).unwrap();
        assert!(load(&mut e, json!({"track": t, "slot": 1, "path": silent.to_string_lossy()})).contains("not the Convolution Reverb"));
        assert!(e.execute("mix.impulse_clear", &json!({"track": t, "slot": 1})).is_err());
        assert_eq!(e.session().sources.len(), sources, "no source was added by a refused load");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Every sample of `out` that is not silent: where it is and its level.
    fn clicks(out: &[f32]) -> Vec<(usize, f32)> {
        out.iter().copied().enumerate().filter(|(_, v)| v.abs() > 1e-3).collect()
    }

    #[test]
    fn a_four_channel_file_plays_each_side_on_both_and_is_saved_with_the_session() {
        let d = dir("true-stereo");
        // A click on the left, and later one on the right (Mix has come to 100 % by then).
        let dry = d.join("dry.wav");
        wav(&dry, 48_000, vec![click(48_000, 24_000, 0.5), click(48_000, 36_000, 0.5)]);
        let mut e = Engine::default();
        e.execute("file.import_audio", &json!({"path": dry.to_string_lossy()})).unwrap();
        let t = e.session().tracks.last().unwrap().id.0;
        let render = |e: &Engine| soundcraft_mix::render_range(e.session(), Range::new(0, 48_000), 512);
        let level = render(&e)[0][24_000];
        e.execute("mix.insert", &json!({"track": t, "plugin": "ir_reverb", "slot": 0})).unwrap();
        e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "mix", "value": 100.0})).unwrap();
        // LL, LR, RL, RR. The right side gets the most: 0.6 and 0.8, an energy of 1.
        let room = d.join("room.wav");
        wav(&room, 48_000, vec![click(9000, 100, 0.5), click(9000, 2000, 0.6), click(9000, 300, 0.25), click(9000, 8500, 0.8)]);
        let r = e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": room.to_string_lossy()})).unwrap();
        assert_eq!((r["channels"].as_u64(), r.get("warning")), (Some(4), None), "{r}");
        let path = d.join("film.scraft");
        e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
        std::fs::remove_file(&room).unwrap();
        let mut again = Engine::default();
        again.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
        for e in [&e, &again] {
            let out = render(e);
            for (side, want) in [[(24_100, 0.5), (36_300, 0.25)], [(26_000, 0.6), (44_500, 0.8)]].iter().enumerate() {
                let got = clicks(&out[side]);
                assert_eq!(got.iter().map(|(at, _)| *at).collect::<Vec<_>>(), want.map(|(at, _)| at), "side {side}");
                assert!(got.iter().zip(want).all(|((_, v), (_, share))| (v - share * level).abs() < 1e-3), "side {side}: {got:?} of {level}");
            }
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn four_mono_files_load_as_one_response_whichever_of_them_is_picked() {
        let d = dir("set");
        let (mut e, t) = clicked(&d);
        // At another rate than the session's, and not all as long: the longest counts.
        let ends = [("L.L", 1000), ("L.R", 2000), ("R.L", 3000), ("R.R", 4000)];
        for (end, at) in ends {
            wav(&d.join(format!("Hall.{end}.wav")), 96_000, vec![click(at + 5000, at, 0.5)]);
        }
        for (end, _) in ends {
            let sources = e.session().sources.len();
            let picked = d.join(format!("Hall.{end}.wav"));
            let r = e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": picked.to_string_lossy()})).unwrap();
            assert_eq!((r["name"].as_str(), r["channels"].as_u64(), r["frames"].as_u64()), (Some("Hall"), Some(4), Some(4500)), "{r}");
            assert_eq!(r["files"].as_array().map(Vec::len), Some(4));
            assert!(r["warning"].as_str().is_some_and(|w| w.contains("stereo track")), "the track is mono: {r}");
            assert_eq!(e.session().sources.len(), sources + 1, "one source holds the set");
            let held = e.session().tracks.last().unwrap().mixer.inserts[0].as_ref().unwrap().sample.unwrap();
            let audio = e.session().pool.get(held).unwrap();
            for (c, (_, at)) in ends.iter().enumerate() {
                let peak = audio.channel(c).unwrap().iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
                assert!(peak.abs_diff(at / 2) <= 1, "channel {c} peaks at {peak}");
            }
            assert!(e.undo());
            assert_eq!(e.session().sources.len(), sources, "one undo step takes all of it back");
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_files_of_a_set_may_be_in_two_formats() {
        let d = dir("set-formats");
        let (mut e, t) = clicked(&d);
        let file = |end: &str, ext: &str| d.join(format!("Hall.{end}.{ext}"));
        let one = || AudioBuffer { sample_rate: 48_000, channels: vec![click(4800, 480, 0.5)] };
        wav(&file("L.L", "wav"), 48_000, one().channels);
        let flac = EncodeOptions::new(craft_audio::EncodeFormat::Flac).with_bit_depth(BitDepth::Int24);
        for end in ["L.R", "R.L", "R.R"] {
            std::fs::write(file(end, "flac"), craft_audio::encode(&one(), &flac).unwrap()).unwrap();
        }
        for picked in [file("L.L", "wav"), file("R.R", "flac")] {
            let r = e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": picked.to_string_lossy()})).unwrap();
            assert_eq!((r["name"].as_str(), r["channels"].as_u64()), (Some("Hall"), Some(4)), "{r}");
        }
        // The file that is asked for is never replaced by one of the same name.
        let gone = file("L.R", "wav");
        let e = e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": gone.to_string_lossy()})).unwrap_err().to_string();
        assert!(e.contains("Hall.L.R.wav"), "{e}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_set_with_a_file_missing_or_unlike_the_others_is_refused_and_a_file_alone_is_mono() {
        let d = dir("set-refused");
        let (mut e, t) = clicked(&d);
        let file = |end: &str| d.join(format!("Hall.{end}.wav"));
        let one = || vec![click(4800, 480, 0.5)];
        let load = |e: &mut Engine| e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": file("L.L").to_string_lossy()}));
        wav(&file("L.L"), 48_000, one());
        let alone = load(&mut e).unwrap();
        assert_eq!((alone["name"].as_str(), alone["channels"].as_u64()), (Some("Hall.L.L"), Some(1)));
        let before = e.session().sources.len();
        wav(&file("R.R"), 48_000, one());
        let missing = load(&mut e).unwrap_err().to_string();
        assert!(missing.contains("Hall.L.R.wav, Hall.R.L.wav") && !missing.contains("R.R"), "{missing}");
        wav(&file("L.R"), 48_000, one());
        wav(&file("R.L"), 48_000, vec![click(4800, 480, 0.5); 2]);
        assert!(load(&mut e).unwrap_err().to_string().contains("Hall.R.L.wav: 2 channels"));
        assert_eq!(e.session().sources.len(), before, "no source was added by a refused load");
        // The stereo file is no part of a set: it is loaded by itself.
        let stereo = e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": file("R.L").to_string_lossy()})).unwrap();
        assert_eq!((stereo["name"].as_str(), stereo["channels"].as_u64()), (Some("Hall.R.L"), Some(2)));
        let before = e.session().sources.len();
        wav(&file("R.L"), 96_000, one());
        assert!(load(&mut e).unwrap_err().to_string().contains("96000 Hz"));
        assert_eq!(e.session().sources.len(), before, "no source was added by a refused load");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// One long file and three short ones: what is read fits, the four channels of the long one's length don't.
    #[test]
    fn a_set_has_to_fit_in_the_session_with_its_shorter_files_filled_up() {
        let d = dir("filled");
        for (end, len) in super::SET.iter().zip([1_000, 10, 10, 10]) {
            wav(&d.join(format!("Room{end}.wav")), 48_000, vec![vec![0.5; len]]);
        }
        let (name, files) = super::set_of(&d.join("Room.L.L.wav")).unwrap();
        let why = super::read_set(name.clone(), &files, 2_000).err().unwrap().to_string();
        assert!(why.contains("already in the session"), "{why}");
        assert_eq!(super::read_set(name, &files, 4_000).unwrap().audio.frames(), 1_000);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Clearing a reverb that has no response does nothing: after a load is undone, it can still
    /// be redone.
    #[test]
    fn clearing_a_reverb_without_a_response_leaves_redo_as_it_is() {
        let d = dir("clear-noop");
        let (mut e, t) = clicked(&d);
        let ir = d.join("ir.wav");
        wav(&ir, 48_000, vec![click(4800, 480, 1.0)]);
        e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": ir.to_string_lossy()})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        let cleared = e.execute("mix.impulse_clear", &json!({"track": t, "slot": 0})).unwrap();
        assert!(cleared["cleared"].is_null(), "{cleared}");
        e.execute("edit.redo", &json!({})).unwrap();
        let held = e.session().tracks.last().unwrap().mixer.inserts[0].as_ref().unwrap().sample;
        assert!(held.is_some(), "the load is redone");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_session_saves_and_reopens_with_its_room_and_a_bounce_carries_it() {
        let d = dir("save");
        let (mut e, t) = clicked(&d);
        let room = d.join("room.wav");
        wav(&room, 48_000, vec![click(24_000, 12_000, 0.8)]);
        e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": room.to_string_lossy()})).unwrap();
        e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "pre_delay", "value": 10.0})).unwrap();
        let before = soundcraft_mix::render_range(e.session(), Range::new(0, 48_000), 512);
        let path = d.join("film.scraft");
        e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
        // The session keeps its own copy: the file the response came from can go.
        std::fs::remove_file(&room).unwrap();
        let mut again = Engine::default();
        again.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
        let ins = again.session().tracks.last().unwrap().mixer.inserts[0].clone().unwrap();
        assert_eq!(ins.plugin, "ir_reverb");
        assert_eq!(ins.sample.and_then(|id| again.session().source(id)).map(|s| s.name.as_str()), Some("room"));
        let after = soundcraft_mix::render_range(again.session(), Range::new(0, 48_000), 512);
        assert_eq!(loudest(&again, 1).0, 13_480, "the room, and the pre-delay of 10 ms");
        let diff = before[0].iter().zip(&after[0]).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(diff < 1e-5, "same audio after reopening: {diff}");
        // A bounce is the same sound, written to a file.
        let mix = d.join("mix.wav");
        again.execute("file.bounce_mix", &json!({"path": mix.to_string_lossy(), "bit_depth": "32f", "dither": false})).unwrap();
        let (_, bounced) = craft_audio::decode(&std::fs::read(&mix).unwrap(), Some("wav")).unwrap();
        let at = bounced.channels[0].iter().copied().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        assert_eq!(at, 13_480);
        std::fs::remove_dir_all(&d).unwrap();
    }
    /// A track imported from another session brings its reverb's response along, under a source of
    /// this session: the donor's source id means nothing here, and may be another sound's.
    #[test]
    fn a_track_imported_from_another_session_keeps_its_response() {
        let d = dir("import-track");
        let (mut donor, t) = clicked(&d);
        let ir = d.join("room.wav");
        wav(&ir, 48_000, vec![click(4800, 480, 1.0)]);
        donor.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": ir.to_string_lossy()})).unwrap();
        let name = donor.session().tracks.last().unwrap().name.clone();
        let theirs = donor.session().tracks.last().unwrap().mixer.inserts[0].as_ref().unwrap().sample.unwrap();
        let path = d.join("donor.scraft").to_string_lossy().into_owned();
        crate::io::save_session(&mut donor, &path).unwrap();

        // Into an empty session, and into one whose own audio is under the donor's source ids.
        let mut crowded = Engine::default();
        let other = d.join("other.wav");
        wav(&other, 48_000, vec![click(48_000, 10, 0.25)]);
        for _ in 0..3 {
            crowded.execute("file.import_audio", &json!({"path": other.to_string_lossy()})).unwrap();
        }
        assert!(crowded.session().source(theirs).is_some(), "the test wants the donor's id taken here");
        for (mut e, alone) in [(Engine::default(), true), (crowded, false)] {
            let r = e.execute("file.import_session_data", &json!({"path": path, "tracks": [name]})).unwrap();
            assert_eq!(r["missing"], json!([]), "{r}");
            let held =
                e.session().tracks.iter().rev().find_map(|t| t.mixer.inserts.first()?.as_ref()?.sample).expect("the reverb still names a response");
            assert_eq!(e.session().source(held).map(|s| s.name.as_str()), Some("room"), "and it is the donor's, not a sound of this session");
            assert!(e.session().pool.get(held).is_some(), "with its audio");
            // Heard where nothing else plays: the click comes back later, through the room.
            let (at, level) = loudest(&e, 1);
            assert!(!alone || (level > 0.1 && at > 1000), "the imported track plays through the room: {level} at {at}");
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A template keeps the reverb and its settings, and no response: the audio does not go with it.
    #[test]
    fn a_template_keeps_the_reverb_without_its_response() {
        let d = dir("template");
        let (mut e, t) = clicked(&d);
        let ir = d.join("room.wav");
        wav(&ir, 48_000, vec![click(4800, 480, 1.0)]);
        e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": ir.to_string_lossy()})).unwrap();
        let path = d.join("with-reverb.scraft").to_string_lossy().into_owned();
        e.execute("session.save_template", &json!({"path": path})).unwrap();
        let mut fresh = Engine::default();
        fresh.execute("session.new", &json!({"template": path})).unwrap();
        let reverb = fresh.session().tracks.iter().find_map(|t| t.mixer.inserts.first()?.clone()).expect("the reverb is in the template");
        assert_eq!(reverb.plugin, "ir_reverb");
        assert_eq!(reverb.sample, None, "it names no source: a template has none");
        assert!(fresh.session().sources.is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// [`clicked`], with a second reverb in the last slot, all wet too, and a response in each.
    fn with_rooms(d: &Path, first: &Path, last: &Path) -> (Engine, u64) {
        let (mut e, t) = clicked(d);
        e.execute("mix.insert", &json!({"track": t, "plugin": "ir_reverb", "slot": 9})).unwrap();
        e.execute("mix.insert_param", &json!({"track": t, "slot": 9, "param": "mix", "value": 100.0})).unwrap();
        for (slot, file) in [(0, first), (9, last)] {
            e.execute("mix.impulse_load", &json!({"track": t, "slot": slot, "path": file.to_string_lossy()})).unwrap();
        }
        (e, t)
    }

    /// The names of the responses that the reverbs in the first and the last slot of track `t` hold.
    fn held(e: &Engine, t: u64) -> [Option<&str>; 2] {
        let inserts = &e.session().track(soundcraft_model::TrackId(t)).unwrap().mixer.inserts;
        [0, 9].map(|slot| inserts[slot].as_ref()?.sample.and_then(|id| e.session().source(id)).map(|s| s.name.as_str()))
    }

    fn load_preset(e: &mut Engine, preset: &Path, t: u64) -> serde_json::Value {
        e.execute("track.load_preset", &json!({"path": preset.to_string_lossy(), "tracks": [t]})).unwrap()
    }

    /// The reverbs of a track preset find their responses in another session by their audio, whatever
    /// the files are called there. Other sounds that session has under the same source ids never stand
    /// in for them: the reverb loads without a response, and the result names what is missing.
    #[test]
    fn a_track_preset_finds_its_responses_by_their_audio_or_says_they_are_missing() {
        let d = dir("preset");
        let file = |name: &str, at: usize| {
            let path = d.join(name);
            wav(&path, 48_000, vec![click(24_000, at, 0.8)]);
            path
        };
        let (room, hall) = (file("room.wav", 12_000), file("hall.wav", 6_000));
        let (mut a, t) = with_rooms(&d, &room, &hall);
        let preset = d.join("preset.json");
        a.execute("track.save_preset", &json!({"path": preset.to_string_lossy(), "track": t})).unwrap();

        // The same rooms, one under another name, loaded the other way round.
        let (mut b, u) = with_rooms(&d, &file("large hall.wav", 6_000), &room);
        let r = load_preset(&mut b, &preset, u);
        assert_eq!(held(&b, u), [Some("room"), Some("large hall")], "{r}");
        assert!(r.get("missing_samples").is_none() && r.get("warning").is_none(), "{r}");
        assert!(b.undo());
        assert_eq!(held(&b, u), [Some("large hall"), Some("room")], "one undo step");

        // Other sounds, under the ids the rooms had.
        let (mut c, v) = with_rooms(&d, &file("door.wav", 3_000), &file("steps.wav", 2_000));
        let ids = |e: &Engine| e.session().sources.iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(ids(&c), ids(&a), "the test wants the same ids in both sessions");
        let r = load_preset(&mut c, &preset, v);
        assert_eq!(held(&c, v), [None, None], "{r}");
        assert_eq!(loudest(&c, 1).0, 1000, "the track is heard dry, not through a sound of this session");
        assert_eq!(r["missing_samples"], json!(["room", "hall"]), "{r}");
        assert!(r["warning"].as_str().is_some_and(|w| w.contains("impulse response")), "{r}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A preset saved before presets described responses has only the saving session's source id, which
    /// says nothing about the audio, even in that session. One saved while a response had no audio (its
    /// file missing when the session opened) has only its name. Both load the reverb with its settings
    /// and without a response, and say so.
    #[test]
    fn a_track_preset_that_does_not_describe_its_response_says_so() {
        let d = dir("preset-undescribed");
        let room = d.join("room.wav");
        wav(&room, 48_000, vec![click(24_000, 12_000, 0.8)]);
        let (mut e, t) = clicked(&d);
        let src = e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": room.to_string_lossy()})).unwrap()["source"].clone();
        let preset = d.join("preset.json");
        let save = |e: &mut Engine| e.execute("track.save_preset", &json!({"path": preset.to_string_lossy(), "track": t, "replace": true})).unwrap();
        let r = save(&mut e);
        assert!(r.get("incomplete_samples").is_none() && r.get("warning").is_none(), "{r}");
        let mut old: serde_json::Value = serde_json::from_slice(&std::fs::read(&preset).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("insert_samples");
        std::fs::write(&preset, old.to_string()).unwrap();
        let r = load_preset(&mut e, &preset, t);
        let reverb = e.session().tracks.last().unwrap().mixer.inserts[0].clone().unwrap();
        assert_eq!((reverb.sample, reverb.params["mix"]), (None, 100.0), "{r}");
        assert!(r["unverified_sample"] == true && r["warning"].is_string() && r["missing_samples"][0].is_string(), "{r}");
        assert_eq!(r["session_sources"], json!([{"source": src, "name": "room"}]), "{r}");
        let on = e.session().tracks.last().unwrap().id;
        let r = e.execute("track.load_preset", &json!({"path": preset.to_string_lossy(), "tracks": [on.0], "use_sources": [src]})).unwrap();
        assert_eq!(held(&e, on.0)[0], Some("room"), "the response the caller confirmed: {r}");
        assert!(r.get("unverified_sample").is_none() && r.get("warning").is_none(), "{r}");
        assert!(e.undo());

        assert!(e.undo());
        e.session_mut().pool.remove(serde_json::from_value(src).unwrap());
        let r = save(&mut e);
        assert_eq!(r["incomplete_samples"], json!(["room"]), "{r}");
        assert!(r["warning"].as_str().is_some_and(|w| w.contains("impulse response")), "{r}");
        let r = load_preset(&mut e, &preset, t);
        assert_eq!((held(&e, t)[0], &r["missing_samples"]), (None, &json!(["room"])), "{r}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The session at `path`, opened with all audio that no plugin plays streamed from its file, as
    /// long audio is.
    fn opened_streaming(path: &str) -> Engine {
        let _threshold = crate::io::StreamThreshold::set(1);
        let mut e = Engine::default();
        e.execute("session.open", &json!({"path": path})).unwrap();
        assert!(crate::io::finish_overviews(std::time::Duration::from_secs(60)));
        e
    }

    /// The stream of the source called `name`, if the session streams it from its file.
    fn stream(e: &Engine, name: &str) -> Option<std::sync::Arc<soundcraft_mix::StreamedAudio>> {
        let source = e.session().sources.iter().find(|s| s.name == name).unwrap();
        soundcraft_mix::streamed(e.session().pool.get(source.id).unwrap())
    }

    /// A session at 96 kHz that streams `room`, a file at that rate, for a clip: with its track, and the file it streams.
    fn streaming_room(d: &Path, room: &Path) -> (Engine, u64, PathBuf) {
        let mut e = Engine::default();
        e.session_mut().sample_rate = soundcraft_time::SampleRate::new(96_000).unwrap();
        e.execute("file.import_audio", &json!({"path": room.to_string_lossy()})).unwrap();
        let session = d.join("96000.scraft").to_string_lossy().into_owned();
        e.execute("session.save_as", &json!({"path": session})).unwrap();
        let e = opened_streaming(&session);
        let file = stream(&e, "room").unwrap().path().to_path_buf();
        let track = e.session().tracks.last().unwrap().id.0;
        (e, track, file)
    }

    /// In the session that saved it, a preset brings its response back after the reverb was given
    /// another one, and after the session was saved and opened again, also when it streams the
    /// response that no plugin plays any more; on an Aux too.
    #[test]
    fn a_track_preset_brings_its_response_back_in_its_own_session() {
        let d = dir("preset-own");
        let (room, hall) = (d.join("room.wav"), d.join("hall.wav"));
        // Converted to the session's rate, so what the session saves is no copy of the file.
        wav(&room, 96_000, vec![click(48_000, 24_000, 0.8)]);
        wav(&hall, 48_000, vec![click(24_000, 6_000, 0.8)]);
        let (mut e, t) = with_rooms(&d, &room, &hall);
        let through_both = loudest(&e, 1).0;
        let preset = d.join("preset.json");
        e.execute("track.save_preset", &json!({"path": preset.to_string_lossy(), "track": t})).unwrap();
        e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": hall.to_string_lossy()})).unwrap();
        assert_ne!(loudest(&e, 1).0, through_both);
        e.execute("track.new", &json!({"kind": "aux"})).unwrap();
        let aux = e.session().tracks.last().unwrap().id.0;
        let session = d.join("film.scraft").to_string_lossy().into_owned();
        e.execute("session.save_as", &json!({"path": session})).unwrap();
        let mut again = Engine::default();
        again.execute("session.open", &json!({"path": session})).unwrap();
        let mut streaming = opened_streaming(&session);
        let streamed = stream(&streaming, "room").unwrap();
        assert!(stream(&again, "room").is_none());
        let reads = streamed.whole_reads();
        for e in [&mut e, &mut again, &mut streaming] {
            for t in [t, aux] {
                let r = load_preset(e, &preset, t);
                assert_eq!(held(e, t), [Some("room"), Some("hall")], "{r}");
                assert!(r.get("missing_samples").is_none(), "{r}");
            }
            assert_eq!(loudest(e, 1).0, through_both, "the track is heard through both again");
        }
        assert_eq!(streamed.whole_reads(), reads + 1, "what is played is the audio that was compared, not another read of the file");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Two sessions at different rates that loaded the same files hold different samples of them, and
    /// once saved each has only its own converted copies on disk. A preset from one still finds its
    /// response in the other.
    #[test]
    fn a_track_preset_finds_its_response_in_a_session_at_another_rate() {
        let d = dir("preset-rate");
        let (room, hall) = (d.join("room.wav"), d.join("hall.wav"));
        for (file, at) in [(&room, 24_000), (&hall, 12_000)] {
            wav(file, 96_000, vec![click(48_000, at, 0.8)]);
        }
        let at = |rate: u32, files: [&Path; 2]| {
            let mut e = Engine::default();
            e.session_mut().sample_rate = soundcraft_time::SampleRate::new(rate).unwrap();
            for _ in 0..2 {
                e.execute("track.new", &json!({"count": 1})).unwrap();
            }
            let [fresh, t] = [0, 1].map(|i| e.session().tracks.iter().rev().nth(i).unwrap().id.0);
            e.execute("mix.insert", &json!({"track": t, "plugin": "ir_reverb", "slot": 0})).unwrap();
            for file in files {
                e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": file.to_string_lossy()})).unwrap();
            }
            e.execute("session.save_as", &json!({"path": d.join(format!("{rate}.scraft")).to_string_lossy()})).unwrap();
            (e, t, fresh)
        };
        let ((mut a, t, _), (mut b, _, fresh)) = (at(48_000, [&hall, &room]), at(44_100, [&room, &hall]));
        let preset = d.join("preset.json");
        a.execute("track.save_preset", &json!({"path": preset.to_string_lossy(), "track": t})).unwrap();
        let r = load_preset(&mut b, &preset, fresh);
        assert_eq!(held(&b, fresh)[0], Some("room"), "{r}");
        assert!(r.get("missing_samples").is_none(), "{r}");

        // And in one at the file's own rate, which streams it for a clip.
        let (mut c, track, streamed) = streaming_room(&d, &room);
        let r = load_preset(&mut c, &preset, track);
        assert_eq!(held(&c, track)[0], Some("room"), "{r}");
        assert!(r.get("missing_samples").is_none(), "{r}");

        // A preset saved there describes the file as before, also when the file is gone by then.
        std::fs::remove_file(streamed).unwrap();
        let next = d.join("next.json");
        c.execute("track.save_preset", &json!({"path": next.to_string_lossy(), "track": track})).unwrap();
        let file = |p: &Path| serde_json::from_slice::<serde_json::Value>(&std::fs::read(p).unwrap()).unwrap()["insert_samples"][0]["file"].clone();
        assert!(file(&preset).is_object());
        assert_eq!(file(&next), file(&preset));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A true-stereo response is found by its four channels, also one put together from four mono files, which no file holds
    /// before a save: in its own session, in one at another rate, and in one that streams it. Another set as long, with the
    /// sides the other way round, never stands in for it.
    #[test]
    fn a_track_preset_finds_a_response_put_together_from_four_files() {
        let d = dir("preset-set");
        let ends = ["L.L", "L.R", "R.L", "R.R"];
        let set = |room: &str, clicks: [usize; 4]| {
            let files = ends.map(|end| d.join(format!("{room}.{end}.wav")));
            files.iter().zip(clicks).for_each(|(file, at)| wav(file, 96_000, vec![click(at + 5000, at, 0.5)]));
            files
        };
        let clicks = [1000, 2000, 3000, 4000];
        let (hall, turned) = (set("Hall", clicks), set("Turned", [3000, 4000, 1000, 2000]));
        let at = |rate: u32, files: &[&Path]| {
            let mut e = Engine::default();
            e.session_mut().sample_rate = soundcraft_time::SampleRate::new(rate).unwrap();
            e.execute("track.new", &json!({"format": "stereo"})).unwrap();
            let t = e.session().tracks.last().unwrap().id.0;
            e.execute("mix.insert", &json!({"track": t, "plugin": "ir_reverb", "slot": 0})).unwrap();
            for file in files {
                e.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": file.to_string_lossy()})).unwrap();
            }
            (e, t)
        };
        let (mut own, t) = at(48_000, &[&hall[0]]);
        let preset = d.join("preset.json");
        own.execute("track.save_preset", &json!({"path": preset.to_string_lossy(), "track": t})).unwrap();
        own.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": turned[0].to_string_lossy()})).unwrap();
        // Each has the set too, picked by another of its files, and plays the other one.
        let (other_rate, u) = at(44_100, &[&hall[2], &turned[0]]);
        let (mut saved, v) = at(96_000, &[&hall[3], &turned[0]]);
        let path = d.join("96000.scraft").to_string_lossy().into_owned();
        saved.execute("session.save_as", &json!({"path": path})).unwrap();
        let streaming = opened_streaming(&path);
        assert!(stream(&streaming, "Hall").is_some(), "the test wants it streamed");
        for (mut e, t) in [(own, t), (other_rate, u), (streaming, v)] {
            assert_eq!(held(&e, t)[0], Some("Turned"));
            let r = load_preset(&mut e, &preset, t);
            assert_eq!(held(&e, t)[0], Some("Hall"), "{r}");
            assert!(r.get("missing_samples").is_none() && r.get("warning").is_none(), "{r}");
            let s = e.session();
            let audio = s.pool.get(s.sources.iter().find(|x| x.name == "Hall").unwrap().id).unwrap();
            let rate = s.sample_rate.hz() as usize;
            assert_eq!(audio.buffer.channels.len(), 4);
            for (c, (heard, at)) in audio.buffer.channels.iter().zip(clicks).enumerate() {
                let peak = heard.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
                assert!(peak.abs_diff(at * rate / 96_000) <= 1, "channel {c} peaks at {peak} at {rate} Hz");
            }
        }

        let (mut e, t) = at(48_000, &[&turned[0]]);
        let r = load_preset(&mut e, &preset, t);
        assert_eq!((held(&e, t)[0], &r["missing_samples"]), (None, &json!(["Hall"])), "{r}");
        // (the streaming session's waveform overview may still be on its way into the folder)
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A confirmed response that the session streams is read into memory for the reverb. If its file is cut off, the
    /// result names it as missing and doesn't offer it again.
    #[test]
    fn a_confirmed_response_is_read_from_its_file_or_named_as_missing() {
        for cut in [false, true] {
            let d = dir(&format!("preset-confirmed-{cut}"));
            let room = d.join("room.wav");
            wav(&room, 96_000, vec![click(48_000, 24_000, 0.8)]);
            let (mut a, t) = clicked(&d);
            a.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": room.to_string_lossy()})).unwrap();
            let preset = d.join("old.json");
            a.execute("track.save_preset", &json!({"path": preset.to_string_lossy(), "track": t})).unwrap();
            let (mut c, track, streamed) = streaming_room(&d, &room);
            let id = c.session().sources.iter().find(|x| x.name == "room").unwrap().id.0;
            let mut old: serde_json::Value = serde_json::from_slice(&std::fs::read(&preset).unwrap()).unwrap();
            old.as_object_mut().unwrap().remove("insert_samples");
            old["mixer"]["inserts"][0]["sample"] = json!(id);
            std::fs::write(&preset, old.to_string()).unwrap();
            if cut {
                std::fs::write(streamed, []).unwrap();
            }
            let r = c.execute("track.load_preset", &json!({"path": preset.to_string_lossy(), "tracks": [track], "use_sources": [id]})).unwrap();
            if cut {
                assert_eq!((held(&c, track)[0], &r["missing_samples"]), (None, &json!(["room"])), "{r}");
            } else {
                assert_eq!(held(&c, track)[0], Some("room"), "{r}");
                assert!(stream(&c, "room").is_none(), "the reverb plays from memory");
            }
            assert!(r.get("session_sources").is_none(), "{r}");
            std::fs::remove_dir_all(&d).unwrap();
        }
    }

    /// A file the session streams can be written again, with another sound of the same length, after a preset was compared
    /// with it. The next preset is compared with what the file holds by now, which is what the reverb would play.
    #[test]
    fn a_track_preset_is_compared_with_what_a_streamed_file_holds_by_now() {
        let d = dir("preset-rewritten");
        let (mut a, t) = clicked(&d);
        let [(room, room_preset), (hall, hall_preset)] = [("room", 24_000), ("hall", 12_000)].map(|(name, at)| {
            let (file, preset) = (d.join(format!("{name}.wav")), d.join(format!("{name}.json")));
            wav(&file, 96_000, vec![click(48_000, at, 0.8)]);
            a.execute("mix.impulse_load", &json!({"track": t, "slot": 0, "path": file.to_string_lossy()})).unwrap();
            a.execute("track.save_preset", &json!({"path": preset.to_string_lossy(), "track": t})).unwrap();
            (file, preset)
        });
        let (mut c, track, streamed) = streaming_room(&d, &room);
        let r = load_preset(&mut c, &hall_preset, track);
        assert_eq!((held(&c, track)[0], &r["missing_samples"]), (None, &json!(["hall"])), "{r}");

        std::fs::write(streamed, std::fs::read(&hall).unwrap()).unwrap();
        assert!(stream(&c, "room").is_some());
        let r = load_preset(&mut c, &room_preset, track);
        assert_eq!((held(&c, track)[0], &r["missing_samples"]), (None, &json!(["room"])), "{r}");
        let r = load_preset(&mut c, &hall_preset, track);
        assert!(held(&c, track)[0].is_some() && r.get("missing_samples").is_none(), "{r}");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
