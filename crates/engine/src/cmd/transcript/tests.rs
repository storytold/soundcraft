use super::*;
use craft_asr::transcribe::{FixedTranscriber, Transcript, Word, seconds_tick};
use craft_audio::AudioBuffer;
use soundcraft_model::{ChannelFormat, Clip, Session, SourceAudio, SourceId, TrackKind};

const RATE: u32 = 48_000;

/// A session with one 2 s audio clip starting at `start` samples, and a stand-in recogniser that
/// hears "hello" at 0.5 s and "world" at 1.5 s into whatever it is given.
fn engine_with_clip(start: i64) -> (Engine, ClipId) {
    let mut s = Session::default();
    let n = 2 * RATE as usize;
    let tone: Vec<f32> = (0..n).map(|i| (i as f32 * 0.05).sin() * 0.2).collect();
    s.pool.insert(SourceId(7), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: RATE, channels: vec![tone] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Dialogue"));
    let id = s.new_clip_id();
    crate::edit::place_clip(&mut s, t, Clip::audio(id, "line", SourceId(7), 0, start, n as i64));
    let mut e = Engine::new(s);
    let word = |text: &str, at: f64| Word { text: text.into(), start: seconds_tick(at), end: seconds_tick(at + 0.3), speaker: None, confidence: 0.9 };
    let transcript =
        Transcript { language: "en".into(), source: String::new(), speakers: Vec::new(), words: vec![word("hello", 0.5), word("world", 1.5)] };
    e.transcriber = Some(Arc::new(FixedTranscriber { transcript, id: "stand-in".into() }));
    (e, id)
}

fn words(v: &Value) -> Vec<(String, i64, i64)> {
    v["clips"][0]["words"]
        .as_array()
        .map(|ws| {
            ws.iter()
                .map(|w| (w["text"].as_str().unwrap_or_default().to_string(), w["start"].as_i64().unwrap_or(-1), w["end"].as_i64().unwrap_or(-1)))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn words_sit_inside_their_clip_on_the_timeline_and_follow_it() {
    let (mut early, id) = engine_with_clip(0);
    let (mut late, late_id) = engine_with_clip(3 * RATE as i64);
    let a = words(&early.execute("transcript.clips", &json!({"clip": id.0})).unwrap());
    let b = words(&late.execute("transcript.clips", &json!({"clip": late_id.0})).unwrap());
    assert_eq!(a.iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["hello", "world"]);
    let clip = late.session().find_clip(late_id).map(|(_, c)| c.range()).unwrap();
    for (_, start, end) in &b {
        assert!(clip.start <= *start && start < end && *end <= clip.end, "word {start}..{end} outside clip {}..{}", clip.start, clip.end);
    }
    // the same audio three seconds later: every word moves by the clip's move, in order
    for (x, y) in a.iter().zip(&b) {
        assert_eq!(y.1 - x.1, 3 * RATE as i64);
    }
    assert!(a[0].2 <= a[1].1, "words overlap or are out of order");
}

#[test]
fn says_why_it_cannot_transcribe() {
    let (mut e, id) = engine_with_clip(0);
    // nothing selected and no clip named
    assert!(e.execute("transcript.clips", &json!({})).is_err());
    // no stand-in and no model downloaded: the error names the download command
    e.transcriber = None;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    e.speech_models = Some(dir.clone());
    let err = e.execute("transcript.clips", &json!({"clip": id.0})).unwrap_err().to_string();
    assert!(err.contains("download") || err.contains("cannot transcribe"), "{err}");
    let listed = e.execute("transcript.models", &json!({})).unwrap();
    assert!(listed["models"].as_array().is_some_and(|m| !m.is_empty() && m.iter().all(|m| m["installed"] == false)));
}

#[test]
fn removing_a_model_leaves_other_files_alone() {
    let (mut e, _) = engine_with_clip(0);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let m = models::find(models::DEFAULT_MODEL).unwrap();
    let folder = models::model_dir(&dir, m);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(m.files[0].name), b"weights").unwrap();
    std::fs::write(folder.join("notes.txt"), b"mine").unwrap();
    e.speech_models = Some(dir.clone());
    let r = e.execute("transcript.remove_model", &json!({})).unwrap();
    assert!(r["freed"].as_u64().is_some_and(|n| n > 0));
    assert!(!folder.join(m.files[0].name).exists());
    assert!(folder.join("notes.txt").exists(), "a file the catalogue does not list was deleted");
}

/// The default model's folder with what a cut-off download leaves in it, and two files that only
/// look like it. Returns the engine, the temporary folder, the model's folder, the leftovers and
/// the others.
fn engine_with_leftovers() -> (Engine, tempfile::TempDir, PathBuf, [PathBuf; 2], [PathBuf; 2]) {
    let (mut e, _) = engine_with_clip(0);
    let tmp = tempfile::tempdir().unwrap();
    let m = models::find(models::DEFAULT_MODEL).unwrap();
    let folder = models::model_dir(tmp.path(), m);
    std::fs::create_dir_all(&folder).unwrap();
    let file = m.files[0].name;
    let left = [folder.join(format!(".{file}.4711.0.part")), folder.join(".manifest.json.4711.1.tmp")];
    let others = [folder.join(format!(".{file}.mine.0.part")), folder.join("take.4711.0.part")];
    for path in left.iter().chain(&others) {
        std::fs::write(path, b"12345").unwrap();
    }
    e.speech_models = Some(tmp.path().to_path_buf());
    (e, tmp, folder, left, others)
}

#[test]
fn removing_a_model_clears_what_a_cut_off_download_left() {
    let (mut e, _tmp, _, left, others) = engine_with_leftovers();
    let r = e.execute("transcript.remove_model", &json!({})).unwrap();
    assert_eq!(r["freed"], 10, "both leftovers count as freed");
    assert!(left.iter().all(|p| !p.exists()), "a leftover of a cut-off download stayed");
    assert!(others.iter().all(|p| p.exists()), "a file no download made was deleted");
}

/// Another window or program may be downloading into the same folder: its files are not touched.
#[test]
fn a_running_download_keeps_its_temporary_files() {
    let (mut e, _tmp, folder, left, _) = engine_with_leftovers();
    let running = std::fs::File::create(folder.join(DOWNLOAD_LOCK)).unwrap();
    running.try_lock().unwrap();
    e.execute("transcript.remove_model", &json!({})).unwrap();
    assert!(left.iter().all(|p| p.exists()), "Remove deleted a running download's files");
    assert!(e.execute("transcript.download_model", &json!({})).is_err(), "a second download ran beside the first");
    assert!(left.iter().all(|p| p.exists()), "a second download deleted the running one's files");
}

/// The link makes the download stop before it fetches anything, so nothing is asked of the network.
#[cfg(unix)]
#[test]
fn the_next_download_clears_what_a_cut_off_one_left() {
    let (mut e, tmp, folder, left, others) = engine_with_leftovers();
    let m = models::find(models::DEFAULT_MODEL).unwrap();
    std::os::unix::fs::symlink(tmp.path().join("nowhere"), folder.join(m.files[0].name)).unwrap();
    assert!(e.execute("transcript.download_model", &json!({})).is_err());
    assert!(left.iter().all(|p| !p.exists()), "a leftover of a cut-off download stayed");
    assert!(others.iter().all(|p| p.exists()), "a file no download made was deleted");
}

/// A link with a model file's name is left alone and does not stop the rest from being removed,
/// also when it leads outside the write roots.
#[cfg(unix)]
#[test]
fn removing_a_model_leaves_a_link_alone_and_goes_on() {
    let (mut e, _) = engine_with_clip(0);
    let tmp = tempfile::tempdir().unwrap();
    let (models_dir, outside) = (tmp.path().join("speech-models"), tmp.path().join("outside.bin"));
    let m = models::find(models::DEFAULT_MODEL).unwrap();
    let folder = models::model_dir(&models_dir, m);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(&outside, b"mine").unwrap();
    let link = folder.join(m.files[0].name);
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    std::fs::write(folder.join("manifest.json"), b"{}").unwrap();
    e.speech_models = Some(models_dir.clone());
    let roots = crate::file_access::AutomationRoots::new(&[models_dir.as_path()], &[models_dir.as_path()]).unwrap();
    crate::file_access::confine(roots.as_ref(), || e.execute("transcript.remove_model", &json!({}))).unwrap();
    assert!(!folder.join("manifest.json").exists(), "the link stopped the removal");
    assert!(link.is_symlink() && outside.exists(), "the link or what it leads to was deleted");
}

/// A model folder outside the write roots is refused the same whether a model is there or not, so
/// the refusal does not tell a confined agent which files exist.
#[test]
fn removing_a_model_outside_the_automation_write_roots_does_not_say_whether_it_is_there() {
    let (mut e, _) = engine_with_clip(0);
    let tmp = tempfile::tempdir().unwrap();
    let (allowed, models_dir) = (tmp.path().join("allowed"), tmp.path().join("settings").join("speech-models"));
    std::fs::create_dir_all(&allowed).unwrap();
    e.speech_models = Some(models_dir.clone());
    let roots = crate::file_access::AutomationRoots::new(&[allowed.as_path()], &[allowed.as_path()]).unwrap();
    let mut remove =
        || crate::file_access::confine(roots.as_ref(), || e.execute("transcript.remove_model", &json!({}))).map_err(|err| err.to_string());
    let missing = remove();
    let m = models::find(models::DEFAULT_MODEL).unwrap();
    let folder = models::model_dir(&models_dir, m);
    std::fs::create_dir_all(&folder).unwrap();
    for f in m.files {
        std::fs::write(folder.join(f.name), b"weights").unwrap();
    }
    assert!(missing.is_err(), "{missing:?}");
    assert_eq!(missing, remove(), "the answer depends on whether the model is there");
    assert!(folder.join(m.files[0].name).exists(), "a file outside the write roots was deleted");
}

#[test]
fn a_clip_longer_than_the_recogniser_takes_is_refused_not_cut_short() {
    let (mut e, _) = engine_with_clip(0);
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Interview"));
    let id = s.new_clip_id();
    // past the recogniser's hour: the clip's length is what counts, so no hour of audio is needed
    let long = craft_asr::audio::MAX_SAMPLES as i64 / asr::SAMPLE_RATE as i64 * RATE as i64 + RATE as i64;
    crate::edit::place_clip(s, t, Clip::audio(id, "interview", SourceId(7), 0, 0, long));
    let err = e.execute("transcript.clips", &json!({"clip": id.0})).unwrap_err().to_string();
    assert!(err.contains("interview"), "the refusal should name the clip: {err}");
}

#[test]
fn a_download_outside_the_automation_write_roots_is_refused_before_it_starts() {
    let (mut e, _) = engine_with_clip(0);
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let (allowed, models_dir) = (base.join("allowed"), base.join("settings").join("speech-models"));
    std::fs::create_dir_all(&allowed).unwrap();
    std::fs::create_dir_all(&models_dir).unwrap();
    e.speech_models = Some(models_dir.clone());
    let roots = crate::file_access::AutomationRoots::new(&[allowed.as_path()], &[allowed.as_path()]).unwrap();
    let err = crate::file_access::confine(roots.as_ref(), || e.execute("transcript.download_model", &json!({}))).unwrap_err().to_string();
    let folder = models::model_dir(&models_dir, models::find(models::DEFAULT_MODEL).unwrap());
    // refused for the model's folder, before anything is fetched or created there
    assert!(err.contains(&folder.display().to_string()), "{err}");
    assert!(!folder.exists(), "the model folder was created outside the write roots");
}

#[test]
fn a_clip_longer_than_one_render_holds_is_refused_not_cut_short() {
    let (mut e, _) = engine_with_clip(0);
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Surround51, Some("Surround interview"));
    let id = s.new_clip_id();
    // under the recogniser's hour, but past what one 5.1 render holds
    let limit = crate::io::render_limit(s.track(t).map_or(1, |t| t.channels())) as i64;
    let len = limit + RATE as i64;
    assert!(len < craft_asr::audio::MAX_SAMPLES as i64 / asr::SAMPLE_RATE as i64 * RATE as i64, "the case must sit under the hour");
    crate::edit::place_clip(s, t, Clip::audio(id, "surround interview", SourceId(7), 0, 0, len));
    let err = e.execute("transcript.clips", &json!({"clip": id.0})).unwrap_err().to_string();
    assert!(err.contains("surround interview"), "the refusal should name the clip: {err}");
}

#[test]
fn a_model_outside_the_automation_read_roots_is_not_read() {
    let (mut e, id) = engine_with_clip(0);
    let tmp = tempfile::tempdir().unwrap();
    let (allowed, models_dir) = (tmp.path().join("allowed"), tmp.path().join("settings").join("speech-models"));
    std::fs::create_dir_all(&allowed).unwrap();
    e.speech_models = Some(models_dir.clone());
    e.transcriber = None;
    let roots = crate::file_access::AutomationRoots::new(&[allowed.as_path()], &[allowed.as_path()]).unwrap();
    let err = crate::file_access::confine(roots.as_ref(), || e.execute("transcript.clips", &json!({"clip": id.0}))).unwrap_err().to_string();
    let folder = models::model_dir(&models_dir, models::find(models::DEFAULT_MODEL).unwrap());
    assert!(err.contains(&folder.display().to_string()), "refused for the model's files: {err}");
}

/// An agent learns the fields from the command's own description, so it names every one of them.
#[test]
fn the_model_list_is_described_with_the_fields_it_has() {
    let (mut e, _) = engine_with_clip(0);
    let listed = e.execute("transcript.models", &json!({})).unwrap();
    let described = specs().into_iter().find(|c| c.id == "transcript.models").map(|c| c.params).unwrap();
    let words: Vec<&str> = described.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').collect();
    for field in listed.as_object().unwrap().keys().chain(listed["models"][0].as_object().unwrap().keys()) {
        assert!(words.contains(&field.as_str()), "`{field}` is not described: {described}");
    }
}

/// Outside the read roots nothing is looked at, so the list says that, and not that a model is missing.
#[test]
fn the_model_list_says_when_the_folder_is_outside_the_read_roots() {
    let (mut e, _) = engine_with_clip(0);
    let tmp = tempfile::tempdir().unwrap();
    let (allowed, models_dir) = (tmp.path().join("allowed"), tmp.path().join("settings").join("speech-models"));
    std::fs::create_dir_all(&allowed).unwrap();
    std::fs::create_dir_all(&models_dir).unwrap();
    e.speech_models = Some(models_dir.clone());
    let mut listed = |read: &Path| {
        let roots = crate::file_access::AutomationRoots::new(&[read], &[]).unwrap();
        let v = crate::file_access::confine(roots.as_ref(), || e.execute("transcript.models", &json!({}))).unwrap();
        v["models"].as_array().cloned().unwrap()
    };
    let outside = listed(&allowed);
    assert!(!outside.is_empty());
    for m in &outside {
        assert!(m["installed"].is_null(), "not looked at, yet reported: {m}");
        assert!(m["reason"].as_str().is_some_and(|r| r.contains("outside the read root")), "{m}");
    }
    for m in &listed(&models_dir) {
        assert_eq!(m["installed"], false, "{m}");
        assert!(m["reason"].is_null(), "{m}");
    }
}

/// Says "sound" when the audio it is given has any, "silence" when it has none.
struct HearsSound;

impl Transcriber for HearsSound {
    fn id(&self) -> String {
        "hears-sound".into()
    }
    fn transcribe(&self, audio: &[f32], _: &Options, _: craft_asr::transcribe::ProgressFn) -> std::result::Result<Transcript, asr::SpeechError> {
        let text = if audio.iter().any(|x| x.abs() > 1e-4) { "sound" } else { "silence" };
        let word = Word { text: text.into(), start: seconds_tick(0.1), end: seconds_tick(0.2), speaker: None, confidence: 1.0 };
        Ok(Transcript { language: "en".into(), source: String::new(), speakers: Vec::new(), words: vec![word] })
    }
}

#[test]
fn a_clip_is_heard_without_another_that_overlaps_it() {
    let (mut e, _) = engine_with_clip(0);
    let s = e.session_mut();
    let n = 2 * RATE as usize;
    s.pool.insert(SourceId(8), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: RATE, channels: vec![vec![0.0; n]] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Overlap"));
    let quiet = s.new_clip_id();
    crate::edit::place_clip(s, t, Clip::audio(quiet, "quiet", SourceId(8), 0, 0, n as i64));
    // a loud clip over the middle of it, as clip-group import can leave on one track
    let loud = s.new_clip_id();
    let over = Clip::audio(loud, "loud", SourceId(7), 0, RATE as i64 / 2, RATE as i64);
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.push(over);
    e.transcriber = Some(Arc::new(HearsSound));
    let heard = words(&e.execute("transcript.clips", &json!({"clip": quiet.0})).unwrap());
    assert_eq!(heard.iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["silence"], "the overlapping clip was heard as part of this one");
    let heard = words(&e.execute("transcript.clips", &json!({"clip": loud.0})).unwrap());
    assert_eq!(heard.iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["sound"]);
}
