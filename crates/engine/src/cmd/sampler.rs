//! The built-in Sampler's sample: `mix.sampler_load` decodes an audio file (WAV, AIFF, FLAC, MP3,
//! OGG, anything `file.import_audio` reads) into a session source, resampled to the session rate,
//! and makes it the sample an instrument or MIDI track's Sampler plays; `mix.sampler_clear` removes it.
//! The source is saved in `Audio Files/` with the session like any other audio, so a session that
//! uses a sample reopens with it. Sampler parameters (root note, key range, ADSR, loop…) are set
//! with `mix.instrument_param`, or all at once with `params` here.
use super::{CommandSpec, bad, has_selection, str_param, tracks_required};

use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{Insert, TrackId, TrackKind};
use std::path::Path;

const SAMPLER: &str = "sampler";

/// Largest sample accepted (frames × channels): ten minutes of 192 kHz stereo.
const MAX_SAMPLE_VALUES: usize = 192_000 * 600 * 2;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "mix.sampler_load",
            "Load Sampler Sample",
            [],
            None,
            "{track?, path, params?: {root_note, key_low, key_high, attack, loop_mode, …}}: an instrument or MIDI track plays the file through the built-in Sampler (made its instrument if it is not already) → {track, source, name, frames, channels, sample_rate}",
            has_selection,
            load
        ),
        cmd!("mix.sampler_clear", "Clear Sampler Sample", [], None, "{track?}: the track's Sampler stops playing its sample", has_selection, clear),
    ]
}

/// Whether track `t` plays an instrument from its notes, so a Sampler on it is heard: an
/// instrument or MIDI track.
fn hosts_sampler(e: &Engine, t: TrackId) -> bool {
    e.session().track(t).is_some_and(|tr| matches!(tr.kind, TrackKind::Instrument | TrackKind::Midi))
}

/// The instrument or MIDI track a sampler command acts on.
fn instrument_track(e: &Engine, id: &str, p: &Value) -> Result<TrackId> {
    let t = tracks_required(e, id, p)?.first().copied().ok_or_else(|| bad(id, "no track"))?;
    if !hosts_sampler(e, t) {
        return Err(bad(id, "only instrument and MIDI tracks have a sampler"));
    }
    Ok(t)
}

fn load(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "mix.sampler_load";
    let path = str_param(p, "path").ok_or_else(|| bad(id, "`path` required"))?.to_string();
    let t = instrument_track(e, id, p)?;
    let info = soundcraft_dsp::plugin_info(SAMPLER).ok_or_else(|| bad(id, "the sampler is not available"))?;
    // Validate the parameters before touching the session.
    let mut values = Vec::new();
    if let Some(v) = p.get("params") {
        let obj = v.as_object().ok_or_else(|| bad(id, "`params` must be an object"))?;
        for (k, v) in obj {
            let pi = info.param(k).ok_or_else(|| bad(id, format!("the sampler has no parameter `{k}`")))?;
            let x = v.as_f64().filter(|x| x.is_finite()).ok_or_else(|| bad(id, format!("`{k}` must be a number")))?;
            values.push((k.clone(), pi.clamp(x as f32)));
        }
    }
    let bytes = crate::io::read_file(&path)?;
    let name = Path::new(&path).file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("Sample").to_string();
    attach(e, t, &name, &bytes, Some(&path), values)
}

/// Decodes `bytes` (a file called `name`, for the format hint) into a new session source and
/// makes it the sample of track `t`'s Sampler, which becomes its instrument if it is not
/// already; `values` are sampler parameters to set. Fails before touching the session.
pub(crate) fn attach(e: &mut Engine, t: TrackId, name: &str, bytes: &[u8], path: Option<&str>, values: Vec<(String, f32)>) -> Result<Value> {
    let id = "mix.sampler_load";
    if !hosts_sampler(e, t) {
        return Err(bad(id, "only instrument and MIDI tracks have a sampler"));
    }
    let info = soundcraft_dsp::plugin_info(SAMPLER).ok_or_else(|| bad(id, "the sampler is not available"))?;
    let ext = Path::new(name).extension().and_then(std::ffi::OsStr::to_str).map(str::to_ascii_lowercase);
    let room = crate::io::remaining_decoded_audio(e.session());
    let (file, buf) = crate::io::decode_whole(bytes, ext.as_deref(), room).map_err(|err| EngineError::Io(format!("{name}: {err}")))?;
    if buf.frames() == 0 || buf.num_channels() == 0 {
        return Err(EngineError::Io(format!("{name}: no audio")));
    }
    // The file's audio before resampling, which a track preset finds the same file by in a session
    // at another rate (`track_more::file_fingerprint`): kept now, so saving one needn't decode it again.
    let own = super::track_more::file_identity(&buf.channels, buf.sample_rate);
    let (limit, why) = crate::io::limit_within(room, MAX_SAMPLE_VALUES, "too long for a sample (ten minutes of 192 kHz stereo at most)");
    let buf = crate::io::at_rate(buf, e.session().sample_rate.hz(), e.src_quality(), limit)
        .map_err(|r| EngineError::Io(format!("{name}: {}", r.message(why))))?;
    let channels = buf.num_channels();
    let s = e.session_mut();
    let src = crate::io::add_source(s, name, buf, path, soundcraft_model::FileFormat::of(&file));
    let (frames, rate, stem) = s.source(src).map_or((0, 0, String::new()), |x| (x.frames, x.sample_rate, x.name.clone()));
    let tr = s.track_mut(t).ok_or_else(|| bad(id, "no track"))?;
    let keep = tr.instrument.as_ref().is_some_and(|i| i.plugin == SAMPLER);
    if !keep {
        let mut ins = Insert::new(SAMPLER);
        for pi in info.params {
            ins.params.insert(pi.id.to_string(), pi.default);
        }
        super::instrument::fill_slot(tr, Some(ins));
    }
    if let Some(ins) = tr.instrument.as_mut() {
        ins.sample = Some(src);
        for (k, v) in values {
            ins.params.insert(k, v);
        }
    }
    if !keep {
        // What the plugin it replaced still has to say about its state isn't the Sampler's.
        e.replace_plugin_state(t, soundcraft_mix::INSTRUMENT_SLOT);
        super::midi_learn::slot_changed(e, t, None, None);
    }
    super::track_more::remember_file_audio(e, src, own);
    Ok(json!({"track": t, "source": src, "name": stem, "frames": frames, "channels": channels, "sample_rate": rate}))
}

fn clear(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "mix.sampler_clear";
    let t = instrument_track(e, id, p)?;
    let ins = e.session_mut().track_mut(t).and_then(|tr| tr.instrument.as_mut()).filter(|i| i.plugin == SAMPLER);
    let ins = ins.ok_or_else(|| bad(id, "the track's instrument is not the sampler"))?;
    let had = ins.sample.take();
    Ok(json!({"track": t, "cleared": had}))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use craft_audio::{AudioBuffer, BitDepth, EncodeFormat, EncodeOptions};
    use serde_json::json;
    use soundcraft_midi::{Note, Sequence};
    use soundcraft_model::{Clip, TrackId};
    use soundcraft_time::{Range, TICKS_PER_QUARTER};
    use std::path::PathBuf;

    /// A scratch folder for one test.
    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sc-sampler-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Writes a generated tone (no recorded or third-party audio) as a 16-bit WAV.
    fn tone_wav(path: &std::path::Path, freq: f32, rate: u32, secs: f32, channels: usize) {
        let n = (rate as f32 * secs) as usize;
        let one: Vec<f32> = (0..n).map(|i| 0.5 * (std::f32::consts::TAU * freq * i as f32 / rate as f32).sin()).collect();
        let buf = AudioBuffer { sample_rate: rate, channels: vec![one; channels] };
        let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
        std::fs::write(path, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
    }

    fn instrument_track(e: &mut Engine) -> TrackId {
        e.execute("track.new", &json!({"kind": "instrument", "format": "stereo"})).unwrap();
        e.session().tracks.last().unwrap().id
    }

    /// One MIDI note (pitch, start in quarter notes, length in quarters) on the track at 120 bpm.
    fn add_notes(e: &mut Engine, t: TrackId, notes: &[(u8, i64, i64)]) {
        let q = TICKS_PER_QUARTER;
        let mut seq = Sequence::default();
        for &(pitch, start, len) in notes {
            seq.notes.push(Note { pitch, velocity: 127, release_velocity: 64, channel: 0, start: start * q, length: len * q });
        }
        let s = e.session_mut();
        let cid = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::midi(cid, "notes", 0, 48_000 * 8, seq));
    }

    fn render(e: &Engine, secs: i64) -> Vec<Vec<f32>> {
        soundcraft_mix::render_range(e.session(), Range::new(0, 48_000 * secs), 512)
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    fn crossings(x: &[f32]) -> usize {
        x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
    }

    #[test]
    fn midi_learn_sampler_load_releases_replaced_synth_assignment_until_undo() {
        let d = dir("midi-learn");
        let wav = d.join("tone.wav");
        tone_wav(&wav, 440.0, 48_000, 0.01, 1);
        let mut e = Engine::default();
        let t = instrument_track(&mut e);
        e.execute("midi.learn.bind", &json!({"target":{"track":t,"parameter":{"plugin":{"slot":null,"plugin":"subtractive_synth","id":"cutoff"}}},"source":{"device":"Keys","channel":1,"cc":75}})).unwrap();
        e.execute("mix.sampler_load", &json!({"track":t,"path":wav})).unwrap();
        assert_eq!(crate::midi_learn::stored(e.session()).count(), 0);
        assert!(e.undo());
        assert_eq!(crate::midi_learn::bindings(e.session()).count(), 1);
        std::fs::remove_file(wav).unwrap();
        std::fs::remove_dir(d).unwrap();
    }

    #[test]
    fn a_sample_in_place_of_another_instrument_does_not_follow_its_automation() {
        let d = dir("lanes");
        let wav = d.join("tone.wav").to_string_lossy().into_owned();
        tone_wav(d.join("tone.wav").as_path(), 440.0, 48_000, 0.1, 1);
        let mut e = Engine::default();
        let t = instrument_track(&mut e);
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth"})).unwrap();
        let lanes = |e: &Engine| e.session().track(t).unwrap().automation.len();
        for left in [0, 1] {
            e.execute("automation.set_point", &json!({"track": t.0, "param": "plugin:instrument:level", "at": 100, "value": -30.0})).unwrap();
            e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav})).unwrap();
            assert_eq!(lanes(&e), left, "another sample in the Sampler keeps the Sampler's own");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn loads_a_sample_plays_it_and_undoes() {
        let d = dir("play");
        let wav = d.join("tone.wav");
        tone_wav(&wav, 440.0, 44_100, 2.0, 1);
        let mut e = Engine::default();
        let t = instrument_track(&mut e);
        add_notes(&mut e, t, &[(60, 0, 1), (72, 2, 1)]);
        assert!(peak(&render(&e, 2)[0]) > 0.0, "the default synth plays the notes first");
        let r = e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy()})).unwrap();
        assert_eq!(r["frames"], 96_000, "resampled to the 48 kHz session: {r}");
        assert_eq!(r["sample_rate"], 48_000);
        assert_eq!(r["channels"], 1);
        assert_eq!(r["name"], "tone");
        let ins = e.session().track(t).unwrap().instrument.clone().unwrap();
        assert_eq!(ins.plugin, "sampler");
        assert_eq!(ins.sample.map(|s| s.0), r["source"].as_u64());
        let out = render(&e, 2);
        // Middle C plays the tone at its pitch for the first quarter (0.5 s), key 72 an octave up.
        let first = &out[0][2400..21_600];
        let second = &out[0][50_400..69_600];
        assert!(peak(first) > 0.05, "the sample plays");
        let (a, b) = (crossings(first), crossings(second));
        assert!((a as f32 - 176.0).abs() <= 2.0, "440 Hz over 0.4 s: {a}");
        assert!((b as f32 - 352.0).abs() <= 3.0, "an octave up: {b}");
        assert!(peak(&out[0][36_000..48_000]) < 1e-3, "released between the notes");
        e.execute("edit.undo", &json!({})).unwrap();
        let back = e.session().track(t).unwrap().instrument.clone().unwrap();
        assert_eq!(back.plugin, "subtractive_synth");
        assert!(back.sample.is_none());
        assert!(e.session().sources.is_empty(), "undo removes the source too");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_midi_track_plays_its_sampler() {
        let d = dir("midi");
        let wav = d.join("tone.wav");
        tone_wav(&wav, 440.0, 48_000, 2.0, 1);
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "midi"})).unwrap();
        let t = e.session().tracks.last().unwrap().id;
        add_notes(&mut e, t, &[(60, 0, 1)]);
        let before = peak(&render(&e, 1)[0]);
        e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy()})).unwrap();
        assert_eq!(e.session().track(t).unwrap().instrument.as_ref().map(|i| i.plugin.as_str()), Some("sampler"));
        assert!(peak(&render(&e, 1)[0]) > before + 0.05, "the note plays the sample: {before}");
        e.execute("mix.sampler_clear", &json!({"track": t.0})).unwrap();
        let _ = std::fs::remove_dir_all(d);
    }

    /// A track preset names its sampler's sample by file, not by this session's source id: in another
    /// session it finds the same file, or says the sample is missing instead of keeping a stale id.
    #[test]
    fn a_preset_sampler_finds_its_sample_or_says_it_is_missing() {
        let d = dir("preset");
        let (wav, other) = (d.join("tone.wav"), d.join("other.wav"));
        tone_wav(&wav, 440.0, 48_000, 0.5, 1);
        tone_wav(&other, 220.0, 48_000, 0.5, 1);
        let preset = d.join("seq.json").to_string_lossy().into_owned();
        let midi = |e: &mut Engine| {
            e.execute("track.new", &json!({"kind": "midi"})).unwrap();
            e.session().tracks.last().unwrap().id
        };
        let mut a = Engine::default();
        let t = midi(&mut a);
        a.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy()})).unwrap();
        a.execute("track.save_preset", &json!({"path": preset, "track": t.0})).unwrap();
        let sample = |e: &Engine, t: TrackId| {
            let id = e.session().track(t).unwrap().instrument.as_ref().and_then(|i| i.sample)?;
            e.session().sources.iter().find(|s| s.id == id).map(|s| s.name.clone())
        };
        // Another session whose pool holds a different file, then the same one.
        let mut b = Engine::default();
        let u = midi(&mut b);
        b.execute("mix.sampler_load", &json!({"track": u.0, "path": other.to_string_lossy()})).unwrap();
        let v = midi(&mut b);
        let r = b.execute("track.load_preset", &json!({"path": preset, "tracks": [v.0]})).unwrap();
        assert_eq!(b.session().track(v).unwrap().instrument.as_ref().map(|i| i.plugin.as_str()), Some("sampler"));
        assert_eq!(sample(&b, v), None, "no other file stands in for the preset's sample");
        assert!(r["missing_samples"].as_array().is_some_and(|m| !m.is_empty()), "the result says the sample is missing: {r}");
        b.execute("mix.sampler_load", &json!({"track": u.0, "path": wav.to_string_lossy()})).unwrap();
        let r = b.execute("track.load_preset", &json!({"path": preset, "tracks": [v.0]})).unwrap();
        assert_eq!(sample(&b, v).as_deref(), Some("tone"), "the same file in this session is found: {r}");
        assert!(r.get("missing_samples").is_none(), "{r}");
        let _ = std::fs::remove_dir_all(d);
    }

    /// A sample whose audio the session couldn't read (as when its file was gone at open) can't be
    /// fingerprinted: the preset keeps its name and the save says it is incomplete, so a later
    /// load names the sample to load again. A sampler with no sample saves as complete.
    #[test]
    fn a_preset_of_a_sample_without_audio_says_it_is_incomplete() {
        let d = dir("preset-no-audio");
        let wav = d.join("tone.wav");
        tone_wav(&wav, 440.0, 48_000, 0.5, 1);
        let preset = d.join("seq.json").to_string_lossy().into_owned();
        let mut a = Engine::default();
        for name in ["Seq", "Empty"] {
            a.execute("track.new", &json!({"name": name, "kind": "midi"})).unwrap();
        }
        let id = |e: &Engine, n: &str| e.session().track_by_name(n).unwrap().id;
        let (seq, empty) = (id(&a, "Seq"), id(&a, "Empty"));
        a.execute("mix.sampler_load", &json!({"track": seq.0, "path": wav.to_string_lossy()})).unwrap();
        a.execute("mix.instrument", &json!({"track": empty.0, "plugin": "sampler"})).unwrap();
        let r = a.execute("track.save_preset", &json!({"path": preset, "track": empty.0})).unwrap();
        assert!(r.get("incomplete_samples").is_none() && r.get("warning").is_none(), "a sampler with no sample is complete: {r}");
        let src = a.session().track(seq).unwrap().instrument.as_ref().and_then(|i| i.sample).unwrap();
        a.session_mut().pool.remove(src);
        let r = a.execute("track.save_preset", &json!({"path": preset, "track": seq.0, "replace": true})).unwrap();
        assert_eq!(r["incomplete_samples"], json!(["tone"]), "the save names the sample it couldn't keep: {r}");
        assert!(r["warning"].is_string(), "{r}");
        let mut b = Engine::default();
        b.execute("track.new", &json!({"kind": "midi"})).unwrap();
        let v = b.session().tracks.last().unwrap().id;
        let r = b.execute("track.load_preset", &json!({"path": preset, "tracks": [v.0]})).unwrap();
        assert_eq!(r["missing_samples"], json!(["tone"]), "the load names the sample to load again: {r}");
        let _ = std::fs::remove_dir_all(d);
    }

    /// A saved session moves its sources to its own `Audio Files/` folder, under names it picks.
    /// A preset still finds its sample after that, and two sessions with different audio under the
    /// same file name don't stand in for each other.
    #[test]
    fn a_preset_sample_is_the_same_audio_not_the_same_file_name() {
        let d = dir("preset-saved");
        let (one, two) = (d.join("one"), d.join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        tone_wav(&one.join("tone.wav"), 440.0, 48_000, 0.5, 1);
        tone_wav(&two.join("tone.wav"), 220.0, 48_000, 0.5, 1);
        let preset = d.join("seq.json").to_string_lossy().into_owned();
        let with_sample = |wav: &std::path::Path| {
            let mut e = Engine::default();
            e.execute("track.new", &json!({"kind": "midi"})).unwrap();
            let t = e.session().tracks.last().unwrap().id;
            e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy()})).unwrap();
            e.execute("track.new", &json!({"kind": "midi"})).unwrap();
            (e, t)
        };
        let sample = |e: &Engine, t: TrackId| e.session().track(t).unwrap().instrument.as_ref().and_then(|i| i.sample);
        // Saved before the session: the session save renames the source's file.
        let (mut a, t) = with_sample(&one.join("tone.wav"));
        a.execute("track.save_preset", &json!({"path": preset, "track": t.0})).unwrap();
        a.execute("session.save_as", &json!({"path": one.join("A.scraft").to_string_lossy()})).unwrap();
        let fresh = a.session().tracks.last().unwrap().id;
        let r = a.execute("track.load_preset", &json!({"path": preset, "tracks": [fresh.0]})).unwrap();
        assert_eq!(sample(&a, fresh), sample(&a, t), "the same audio, under its new file: {r}");
        // Saved after: its file is now `Audio Files/...`, a name another session can use for other audio.
        a.execute("track.save_preset", &json!({"path": preset, "track": t.0, "replace": true})).unwrap();
        let (mut b, u) = with_sample(&two.join("tone.wav"));
        b.execute("session.save_as", &json!({"path": two.join("B.scraft").to_string_lossy()})).unwrap();
        let path_of = |e: &Engine, t: TrackId| e.session().sources.iter().find(|x| Some(x.id) == sample(e, t)).map(|x| x.path.clone());
        assert_eq!(path_of(&a, t), path_of(&b, u), "both sessions keep their sample under the same name");
        let fresh = b.session().tracks.last().unwrap().id;
        let r = b.execute("track.load_preset", &json!({"path": preset, "tracks": [fresh.0]})).unwrap();
        assert_eq!(sample(&b, fresh), None, "other audio under the same name doesn't stand in: {r}");
        assert!(r["missing_samples"].as_array().is_some_and(|m| !m.is_empty()), "{r}");
        let _ = std::fs::remove_dir_all(d);
    }

    /// A session plays its sample resampled to its own rate: a preset's sample is still found in a
    /// session at another rate that loaded the same file, and other audio of the same length under
    /// the same file name still doesn't stand in for it.
    #[test]
    fn a_preset_sample_is_found_in_a_session_at_another_rate() {
        let d = dir("preset-rate");
        let (one, two) = (d.join("one"), d.join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        tone_wav(&one.join("tone.wav"), 440.0, 44_100, 0.5, 1);
        tone_wav(&two.join("tone.wav"), 220.0, 44_100, 0.5, 1);
        let preset = d.join("seq.json").to_string_lossy().into_owned();
        let at = |rate: u32, wav: &std::path::Path| {
            let mut e = Engine::default();
            e.session_mut().sample_rate = soundcraft_time::SampleRate::new(rate).unwrap();
            e.execute("track.new", &json!({"kind": "midi"})).unwrap();
            let t = e.session().tracks.last().unwrap().id;
            e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy()})).unwrap();
            e.execute("track.new", &json!({"kind": "midi"})).unwrap();
            let fresh = e.session().tracks.last().unwrap().id;
            (e, t, fresh)
        };
        let sample = |e: &Engine, t: TrackId| e.session().track(t).unwrap().instrument.as_ref().and_then(|i| i.sample);
        let (mut a, t, _) = at(48_000, &one.join("tone.wav"));
        a.execute("track.save_preset", &json!({"path": preset, "track": t.0})).unwrap();
        let (mut b, u, fresh) = at(44_100, &one.join("tone.wav"));
        let r = b.execute("track.load_preset", &json!({"path": preset, "tracks": [fresh.0]})).unwrap();
        assert!(sample(&b, fresh).is_some() && sample(&b, fresh) == sample(&b, u), "the same file at another rate is found: {r}");
        assert!(r.get("missing_samples").is_none(), "{r}");
        let (mut c, _, fresh) = at(44_100, &two.join("tone.wav"));
        let r = c.execute("track.load_preset", &json!({"path": preset, "tracks": [fresh.0]})).unwrap();
        assert_eq!(sample(&c, fresh), None, "other audio under the same name doesn't stand in: {r}");
        assert!(r["missing_samples"].as_array().is_some_and(|m| !m.is_empty()), "{r}");
        let _ = std::fs::remove_dir_all(d);
    }

    /// The same file, converted to this session's rate when it was imported as a clip rather than
    /// loaded into a sampler, is found too: its file is decoded and checked against the converted
    /// audio the session plays. Once a session holds only the converted copy (saved and opened
    /// again), nothing ties that copy to the file, so the sample is reported missing, not guessed.
    #[test]
    fn a_preset_sample_is_found_in_audio_converted_on_import() {
        let d = dir("preset-import");
        let wav = d.join("tone.wav");
        tone_wav(&wav, 440.0, 48_000, 0.5, 1);
        let preset = d.join("seq.json").to_string_lossy().into_owned();
        let midi_track = |e: &mut Engine| {
            e.execute("track.new", &json!({"kind": "midi"})).unwrap();
            e.session().tracks.last().unwrap().id
        };
        let load = |e: &mut Engine, t: TrackId| {
            let r = e.execute("track.load_preset", &json!({"path": preset, "tracks": [t.0]})).unwrap();
            (e.session().track(t).unwrap().instrument.as_ref().and_then(|i| i.sample), r)
        };
        let mut a = Engine::default();
        let t = midi_track(&mut a);
        a.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy()})).unwrap();
        a.execute("track.save_preset", &json!({"path": preset, "track": t.0})).unwrap();

        let imported = || {
            let mut e = Engine::default();
            e.session_mut().sample_rate = soundcraft_time::SampleRate::new(44_100).unwrap();
            e.execute("file.import_audio", &json!({"path": wav.to_string_lossy()})).unwrap();
            e
        };
        let mut b = imported();
        let t = midi_track(&mut b);
        let (found, r) = load(&mut b, t);
        assert!(found.is_some() && found == b.session().sources.first().map(|s| s.id), "the imported file is found: {r}");
        assert!(r.get("missing_samples").is_none(), "{r}");

        let song = d.join("song.scraft").to_string_lossy().into_owned();
        imported().execute("session.save_as", &json!({"path": song})).unwrap();
        let mut c = Engine::default();
        c.execute("session.open", &json!({"path": song})).unwrap();
        let t = midi_track(&mut c);
        let (found, r) = load(&mut c, t);
        assert_eq!(found, None, "the converted copy can't be tied to the file: {r}");
        assert!(r["missing_samples"].as_array().is_some_and(|m| !m.is_empty()), "{r}");
        let _ = std::fs::remove_dir_all(d);
    }

    /// The preset's sample is found in a session that converted the file at any quality, not only
    /// the one set now.
    #[test]
    fn a_preset_sample_is_found_at_any_conversion_quality() {
        let d = dir("preset-quality");
        let wav = d.join("tone.wav");
        tone_wav(&wav, 440.0, 48_000, 0.5, 1);
        let preset = d.join("seq.json").to_string_lossy().into_owned();
        let mut a = Engine::default();
        let t = instrument_track(&mut a);
        a.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy()})).unwrap();
        a.execute("track.save_preset", &json!({"path": preset, "track": t.0})).unwrap();
        let mut missing = Vec::new();
        for quality in ["better", "low", "medium", "good", "best"] {
            let mut b = Engine::default();
            b.session_mut().sample_rate = soundcraft_time::SampleRate::new(44_100).unwrap();
            b.execute("setup.src_quality", &json!({"quality": quality})).unwrap();
            b.execute("file.import_audio", &json!({"path": wav.to_string_lossy()})).unwrap();
            b.execute("setup.src_quality", &json!({"quality": "better"})).unwrap();
            let u = instrument_track(&mut b);
            let r = b.execute("track.load_preset", &json!({"path": preset, "tracks": [u.0]})).unwrap();
            if r.get("missing_samples").is_some() {
                missing.push(quality);
            }
        }
        assert_eq!(missing, Vec::<&str>::new(), "the imported file is the preset's sample");
        let _ = std::fs::remove_dir_all(d);
    }

    /// A sample loaded from bytes (dropped into the browser) keeps its file's identity as one
    /// loaded by path does, so a preset saved from it finds the same file at another rate.
    #[test]
    fn a_preset_of_a_dropped_sample_is_found_at_another_rate() {
        let d = dir("preset-dropped");
        let wav = d.join("tone.wav");
        tone_wav(&wav, 440.0, 44_100, 0.5, 1);
        let preset = d.join("seq.json").to_string_lossy().into_owned();
        let mut a = Engine::default();
        let t = instrument_track(&mut a);
        crate::io::load_sampler_bytes(&mut a, t, "tone.wav", &std::fs::read(&wav).unwrap()).unwrap();
        a.execute("track.save_preset", &json!({"path": preset, "track": t.0})).unwrap();
        let mut b = Engine::default();
        b.session_mut().sample_rate = soundcraft_time::SampleRate::new(44_100).unwrap();
        let u = instrument_track(&mut b);
        let src = b.execute("mix.sampler_load", &json!({"track": u.0, "path": wav.to_string_lossy()})).unwrap()["source"].as_u64();
        let fresh = instrument_track(&mut b);
        let r = b.execute("track.load_preset", &json!({"path": preset, "tracks": [fresh.0]})).unwrap();
        let found = b.session().track(fresh).unwrap().instrument.as_ref().and_then(|i| i.sample).map(|s| s.0);
        assert!(found.is_some() && found == src, "the same file at another rate is found: {r}");
        let _ = std::fs::remove_dir_all(d);
    }

    /// A preset saved before presets recorded their sample (no `sample` key) has only the saving
    /// session's source id, which says nothing about the audio. Another session that reuses the id
    /// for other audio must not play that audio, and even the session that holds the original
    /// doesn't bind by id alone: the rest of the preset applies, the Sampler loads empty, and the
    /// result says why. Loading the sample again on purpose keeps the preset's Sampler settings.
    #[test]
    fn a_preset_older_than_sample_matching_never_binds_by_source_id() {
        let d = dir("preset-legacy");
        let (wav, other) = (d.join("tone.wav"), d.join("other.wav"));
        tone_wav(&wav, 440.0, 48_000, 0.5, 1);
        tone_wav(&other, 220.0, 48_000, 0.5, 1);
        let preset = d.join("old.json");
        let with_sample = |wav: &std::path::Path| {
            let mut e = Engine::default();
            e.execute("track.new", &json!({"kind": "midi"})).unwrap();
            let t = e.session().tracks.last().unwrap().id;
            e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy(), "params": {"root_note": 48}})).unwrap();
            e.execute("track.new", &json!({"kind": "midi"})).unwrap();
            let fresh = e.session().tracks.last().unwrap().id;
            (e, t, fresh)
        };
        let instrument = |e: &Engine, t: TrackId| e.session().track(t).unwrap().instrument.clone();
        let (mut a, t, fresh) = with_sample(&wav);
        a.execute("track.save_preset", &json!({"path": preset.to_string_lossy(), "track": t.0})).unwrap();
        // As a preset written before this change: the instrument names its sample by id only.
        let mut old: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&preset).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("sample");
        std::fs::write(&preset, old.to_string()).unwrap();
        let load = |e: &mut Engine, t: TrackId| e.execute("track.load_preset", &json!({"path": preset.to_string_lossy(), "tracks": [t.0]})).unwrap();
        let unverified = |r: &serde_json::Value| {
            r["unverified_sample"] == true && r["warning"].is_string() && r["missing_samples"].as_array().is_some_and(|m| !m.is_empty())
        };

        // The session that saved it: the id still names the original, but nothing proves it.
        let r = load(&mut a, fresh);
        let (was, now) = (instrument(&a, t).unwrap(), instrument(&a, fresh).unwrap());
        assert_eq!(now.plugin, was.plugin, "the preset's instrument applies: {r}");
        assert_eq!(now.params.get("root_note"), was.params.get("root_note"), "with its settings: {r}");
        assert_eq!(now.sample, None, "but not its sample by id alone: {r}");
        assert!(unverified(&r), "the result says why the Sampler is empty: {r}");
        // It names what this session has under the id, and binds it once the caller says it is the one.
        assert_eq!(r["session_sources"], json!([{"source": was.sample.unwrap().0, "name": "tone"}]), "{r}");
        let confirm = |e: &mut Engine, t: TrackId, ids: serde_json::Value| {
            e.execute("track.load_preset", &json!({"path": preset.to_string_lossy(), "tracks": [t.0], "use_sources": ids})).unwrap()
        };
        let r = confirm(&mut a, fresh, json!([was.sample.unwrap().0 + 1_000]));
        assert!(instrument(&a, fresh).unwrap().sample.is_none() && unverified(&r), "another id confirms nothing: {r}");
        let r = confirm(&mut a, fresh, json!([was.sample.unwrap().0]));
        assert_eq!(instrument(&a, fresh), Some(was.clone()), "confirmed, the preset is whole: {r}");
        assert!(r.get("missing_samples").is_none() && r.get("warning").is_none() && r.get("session_sources").is_none(), "{r}");
        assert!(a.undo());
        assert_eq!(instrument(&a, fresh).unwrap().sample, None);
        // Relinking on purpose keeps the preset's Sampler settings.
        a.execute("mix.sampler_load", &json!({"track": fresh.0, "path": wav.to_string_lossy()})).unwrap();
        let relinked = instrument(&a, fresh).unwrap();
        assert!(relinked.sample.is_some() && relinked.params.get("root_note") == was.params.get("root_note"), "{relinked:?}");

        // Another session that holds other audio under the same id.
        let (mut b, u, fresh) = with_sample(&other);
        assert_eq!(instrument(&b, u).unwrap().sample, was.sample, "the other session reuses the preset's source id");
        let r = load(&mut b, fresh);
        assert_eq!(instrument(&b, fresh).unwrap().sample, None, "other audio under that id doesn't stand in: {r}");
        assert!(unverified(&r), "{r}");
        assert_eq!(r["session_sources"][0]["name"], "other", "it is offered by its own name: {r}");

        // A session with nothing under that id has nothing to offer.
        let mut c = Engine::default();
        c.execute("track.new", &json!({"kind": "midi"})).unwrap();
        let only = c.session().tracks.last().unwrap().id;
        let r = confirm(&mut c, only, json!([was.sample.unwrap().0]));
        assert!(instrument(&c, only).unwrap().sample.is_none() && unverified(&r) && r.get("session_sources").is_none(), "{r}");
        let _ = std::fs::remove_dir_all(d);
    }

    /// A sample's file edited outside SoundCraft after a session loaded it, to other audio of the
    /// same length, no longer speaks for the audio that session plays: neither when the preset is
    /// saved nor when it is loaded at another rate.
    #[test]
    fn an_edited_sample_file_does_not_stand_in_for_the_loaded_audio() {
        let d = dir("preset-edited");
        let wav = d.join("tone.wav");
        let preset = d.join("seq.json").to_string_lossy().into_owned();
        let at = |rate: u32| {
            let mut e = Engine::default();
            e.session_mut().sample_rate = soundcraft_time::SampleRate::new(rate).unwrap();
            e.execute("track.new", &json!({"kind": "midi"})).unwrap();
            let t = e.session().tracks.last().unwrap().id;
            e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy()})).unwrap();
            e.execute("track.new", &json!({"kind": "midi"})).unwrap();
            let fresh = e.session().tracks.last().unwrap().id;
            (e, t, fresh)
        };
        let sample = |e: &Engine, t: TrackId| e.session().track(t).unwrap().instrument.as_ref().and_then(|i| i.sample);
        // Saved after the edit: the preset names the 440 Hz take, the file now holds a 220 Hz one.
        tone_wav(&wav, 440.0, 44_100, 0.5, 1);
        let (mut a, t, _) = at(48_000);
        tone_wav(&wav, 220.0, 44_100, 0.5, 1);
        a.execute("track.save_preset", &json!({"path": preset, "track": t.0})).unwrap();
        let (mut b, _, fresh) = at(44_100);
        let r = b.execute("track.load_preset", &json!({"path": preset, "tracks": [fresh.0]})).unwrap();
        assert_eq!(sample(&b, fresh), None, "the edited file's audio doesn't stand in for the saved take: {r}");
        // Loaded after the edit: the session plays the 220 Hz take, the file holds the 440 Hz one again.
        tone_wav(&wav, 440.0, 44_100, 0.5, 1);
        let (mut a, t, _) = at(48_000);
        a.execute("track.save_preset", &json!({"path": preset, "track": t.0, "replace": true})).unwrap();
        tone_wav(&wav, 220.0, 44_100, 0.5, 1);
        let (mut c, _, fresh) = at(44_100);
        tone_wav(&wav, 440.0, 44_100, 0.5, 1);
        let r = c.execute("track.load_preset", &json!({"path": preset, "tracks": [fresh.0]})).unwrap();
        assert_eq!(sample(&c, fresh), None, "the session's audio isn't the saved take, whatever its file now holds: {r}");
        assert!(r["missing_samples"].as_array().is_some_and(|m| !m.is_empty()), "{r}");
        let _ = std::fs::remove_dir_all(d);
    }

    /// The sampler keeps its file's own-rate identity from the audio it loaded, so saving a preset
    /// doesn't read the file again: a preset saved after the file is gone still finds the same file
    /// in a session at another rate.
    #[test]
    fn a_preset_keeps_the_file_identity_the_sampler_loaded() {
        let d = dir("preset-kept");
        let wav = d.join("tone.wav");
        let preset = d.join("seq.json").to_string_lossy().into_owned();
        let at = |rate: u32| {
            let mut e = Engine::default();
            e.session_mut().sample_rate = soundcraft_time::SampleRate::new(rate).unwrap();
            e.execute("track.new", &json!({"kind": "midi"})).unwrap();
            let t = e.session().tracks.last().unwrap().id;
            e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy()})).unwrap();
            e.execute("track.new", &json!({"kind": "midi"})).unwrap();
            let fresh = e.session().tracks.last().unwrap().id;
            (e, t, fresh)
        };
        tone_wav(&wav, 440.0, 44_100, 0.5, 1);
        let (mut a, t, _) = at(48_000);
        std::fs::remove_file(&wav).unwrap();
        let r = a.execute("track.save_preset", &json!({"path": preset, "track": t.0})).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&preset).unwrap()).unwrap();
        assert!(saved["sample"].get("file").is_some(), "the preset keeps the file's identity: {r} {saved}");
        tone_wav(&wav, 440.0, 44_100, 0.5, 1);
        let (mut b, u, fresh) = at(44_100);
        let r = b.execute("track.load_preset", &json!({"path": preset, "tracks": [fresh.0]})).unwrap();
        let sample = |e: &Engine, t: TrackId| e.session().track(t).unwrap().instrument.as_ref().and_then(|i| i.sample);
        assert!(sample(&b, fresh).is_some() && sample(&b, fresh) == sample(&b, u), "the same file at another rate is found: {r}");
        let _ = std::fs::remove_dir_all(d);
    }

    /// An opened backup has no file of its own, but its sampler's audio is still known by its file.
    #[test]
    fn a_preset_from_a_backup_keeps_the_file_identity() {
        let d = dir("preset-backup");
        let (wav, song) = (d.join("tone.wav"), d.join("Song.scraft"));
        tone_wav(&wav, 440.0, 44_100, 0.5, 1);
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "midi"})).unwrap();
        let t = e.session().tracks[0].id;
        e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav})).unwrap();
        for _ in 0..2 {
            e.execute("session.save_as", &json!({"path": song, "replace": true})).unwrap();
            e.execute("track.new", &json!({})).unwrap();
        }
        let mut b = Engine::default();
        b.execute("session.open", &json!({"path": d.join("Backups/Song backup 1.scraft")})).unwrap();
        assert!(b.path.is_none());
        let preset = d.join("seq.json");
        b.execute("track.save_preset", &json!({"path": preset, "track": t.0})).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&preset).unwrap()).unwrap();
        assert!(saved["sample"].get("file").is_some(), "{saved}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn loads_dropped_bytes_as_one_undo_step() {
        let d = dir("bytes");
        let wav = d.join("tone.wav");
        tone_wav(&wav, 440.0, 48_000, 0.5, 1);
        let bytes = std::fs::read(&wav).unwrap();
        let mut e = Engine::default();
        let t = instrument_track(&mut e);
        let steps = e.undo_history().len();
        let slot_generation = e.state_generation(t, soundcraft_mix::INSTRUMENT_SLOT);
        let r = crate::io::load_sampler_bytes(&mut e, t, "dropped.wav", &bytes).unwrap();
        assert_ne!(e.state_generation(t, soundcraft_mix::INSTRUMENT_SLOT), slot_generation, "the slot is given another state");
        assert_eq!(r["name"], "dropped");
        assert_eq!(r["frames"], 24_000);
        assert_eq!(e.undo_label(), Some("Load Sampler Sample"));
        assert_eq!(e.undo_history().len(), steps + 1);
        let src = e.session().sources.first().cloned().unwrap();
        assert!(src.unsaved, "written into Audio Files on the next save");
        assert!(e.undo());
        assert_eq!(e.state_generation(t, soundcraft_mix::INSTRUMENT_SLOT), slot_generation, "Undo brings back the generation of its document");
        assert!(e.session().sources.is_empty());
        assert_eq!(e.session().track(t).unwrap().instrument.as_ref().map(|i| i.plugin.as_str()), Some("subtractive_synth"));
        assert!(crate::io::load_sampler_bytes(&mut e, t, "junk.wav", b"not audio").is_err());
        e.execute("track.new", &json!({"kind": "audio"})).unwrap();
        let audio = e.session().tracks.last().unwrap().id;
        assert!(crate::io::load_sampler_bytes(&mut e, audio, "tone.wav", &bytes).is_err(), "an audio track");
        assert!(e.session().sources.is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn loads_flac_and_aiff_too() {
        let d = dir("formats");
        let n = 4800;
        let tone: Vec<f32> = (0..n).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / 96_000.0).sin()).collect();
        let buf = AudioBuffer { sample_rate: 96_000, channels: vec![tone.clone(), tone] };
        let mut e = Engine::default();
        let t = instrument_track(&mut e);
        for format in [EncodeFormat::Flac, EncodeFormat::Aiff] {
            let ext = format.extension();
            let path = d.join(format!("tone.{ext}"));
            let opts = EncodeOptions::new(format);
            std::fs::write(&path, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
            let r = e.execute("mix.sampler_load", &json!({"track": t.0, "path": path.to_string_lossy()})).unwrap();
            assert_eq!(r["channels"], 2, "{ext}");
            assert_eq!(r["frames"], 2400, "{ext}: 96 kHz resampled to the 48 kHz session");
        }
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn instrument_params_reach_the_sampler() {
        let d = dir("params");
        let wav = d.join("tone.wav");
        tone_wav(&wav, 440.0, 48_000, 2.0, 2);
        let mut e = Engine::default();
        let t = instrument_track(&mut e);
        add_notes(&mut e, t, &[(60, 0, 1)]);
        e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy(), "params": {"key_low": 61}})).unwrap();
        assert_eq!(peak(&render(&e, 1)[0]), 0.0, "key 60 is below the key range");
        e.execute("mix.instrument_param", &json!({"track": t.0, "param": "key_low", "value": 0})).unwrap();
        e.execute("mix.instrument_param", &json!({"track": t.0, "param": "root_note", "value": 48})).unwrap();
        let out = render(&e, 1);
        assert!((crossings(&out[0][2400..21_600]) as f32 - 352.0).abs() <= 3.0, "root note 48: key 60 plays an octave up");
        assert!(peak(&out[1]) > 0.05, "a stereo sample plays on both sides");
        assert!(e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy(), "params": {"nope": 1}})).is_err());
        assert!(e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy(), "params": {"root_note": "C3"}})).is_err());
        assert!(e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy(), "params": 3})).is_err());
        assert_eq!(e.session().sources.len(), 1, "rejected loads add nothing");
        // Reloading keeps the sampler's settings and swaps the sample.
        let r = e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy()})).unwrap();
        let ins = e.session().track(t).unwrap().instrument.clone().unwrap();
        assert_eq!(ins.params.get("root_note"), Some(&48.0));
        assert_eq!(ins.sample.map(|s| s.0), r["source"].as_u64());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn clear_silences_the_sampler() {
        let d = dir("clear");
        let wav = d.join("tone.wav");
        tone_wav(&wav, 440.0, 48_000, 1.0, 1);
        let mut e = Engine::default();
        let t = instrument_track(&mut e);
        add_notes(&mut e, t, &[(60, 0, 1)]);
        e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy()})).unwrap();
        assert!(peak(&render(&e, 1)[0]) > 0.05);
        let r = e.execute("mix.sampler_clear", &json!({"track": t.0})).unwrap();
        assert!(r["cleared"].is_u64());
        assert_eq!(peak(&render(&e, 1)[0]), 0.0);
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "drum_synth"})).unwrap();
        assert!(e.execute("mix.sampler_clear", &json!({"track": t.0})).is_err(), "not a sampler");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_sampled_session_saves_and_reopens_with_its_sample() {
        let d = dir("save");
        let wav = d.join("pluck.wav");
        tone_wav(&wav, 330.0, 22_050, 1.0, 1);
        let mut e = Engine::default();
        let t = instrument_track(&mut e);
        add_notes(&mut e, t, &[(64, 0, 1)]);
        e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy(), "params": {"root_note": 64, "loop_mode": 1}})).unwrap();
        let before = render(&e, 1);
        let path = d.join("song.scraft");
        e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
        std::fs::remove_file(&wav).unwrap();
        let mut e2 = Engine::default();
        e2.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
        let ins = e2.session().track(t).unwrap().instrument.clone().unwrap();
        assert_eq!(ins.plugin, "sampler");
        assert_eq!(ins.params.get("loop_mode"), Some(&1.0));
        let after = render(&e2, 1);
        assert!(peak(&after[0]) > 0.05, "the saved copy in Audio Files plays");
        let diff = before[0].iter().zip(&after[0]).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(diff < 1e-5, "same audio after reopening: {diff}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn refuses_bad_input() {
        let d = dir("bad");
        let junk = d.join("junk.wav");
        std::fs::write(&junk, b"definitely not audio").unwrap();
        let empty = d.join("empty.wav");
        let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
        std::fs::write(&empty, craft_audio::encode(&AudioBuffer { sample_rate: 48_000, channels: vec![vec![]] }, &opts).unwrap()).unwrap();
        let wav = d.join("ok.wav");
        tone_wav(&wav, 440.0, 48_000, 0.1, 1);
        let mut e = Engine::default();
        let t = instrument_track(&mut e);
        e.execute("track.new", &json!({"kind": "audio"})).unwrap();
        let audio = e.session().tracks.last().unwrap().id;
        let load = |e: &mut Engine, track: u64, path: &std::path::Path| {
            e.execute("mix.sampler_load", &json!({"track": track, "path": path.to_string_lossy()}))
        };
        assert!(load(&mut e, t.0, &junk).is_err(), "not audio");
        assert!(load(&mut e, t.0, &empty).is_err(), "no frames");
        assert!(load(&mut e, t.0, &d.join("missing.wav")).is_err(), "missing file");
        assert!(load(&mut e, audio.0, &wav).is_err(), "an audio track");
        assert!(load(&mut e, 999_999, &wav).is_err(), "no such track");
        assert!(e.execute("mix.sampler_load", &json!({"track": t.0})).is_err(), "no path");
        assert!(e.execute("mix.sampler_clear", &json!({"track": audio.0})).is_err());
        assert!(e.session().sources.is_empty());
        assert_eq!(e.session().track(t).unwrap().instrument.as_ref().map(|i| i.plugin.as_str()), Some("subtractive_synth"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn missing_media_plays_silence() {
        let d = dir("missing");
        let wav = d.join("tone.wav");
        tone_wav(&wav, 440.0, 48_000, 1.0, 1);
        let mut e = Engine::default();
        let t = instrument_track(&mut e);
        add_notes(&mut e, t, &[(60, 0, 1)]);
        let r = e.execute("mix.sampler_load", &json!({"track": t.0, "path": wav.to_string_lossy()})).unwrap();
        let src = soundcraft_model::SourceId(r["source"].as_u64().unwrap());
        e.session_mut().pool.remove(src);
        assert_eq!(peak(&render(&e, 1)[0]), 0.0);
        let _ = std::fs::remove_dir_all(d);
    }
}
