use super::*;
use crate::Engine;
use craft_audio::{AudioBuffer, EncodeOptions};
use soundcraft_model::ChannelFormat;

fn tone_wav(dir: &std::path::Path, name: &str) -> String {
    let tone: Vec<f32> = (0..4_800).map(|i| (i as f32 * 0.1).sin() * 0.2).collect();
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
    let bytes = craft_audio::encode(&buf, &EncodeOptions::default()).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path.to_string_lossy().into_owned()
}

/// Issue #597: the app decodes on a worker thread and hands the audio over; the command then
/// only places it. Audio decoded for another rate is ignored and the file is read again.
#[test]
fn import_audio_places_audio_offered_by_a_worker() {
    let dir = std::env::temp_dir().join(format!("sc-import-offered-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = tone_wav(&dir, "tone.wav");

    let mut e = Engine::default();
    let rate = e.session().sample_rate.hz();
    let decoded = std::thread::spawn({
        let wav = wav.clone();
        move || crate::io::decode_import(&wav, rate)
    })
    .join()
    .unwrap()
    .unwrap();
    assert_eq!(decoded.frames(), 4_800);
    e.offer_import(decoded);
    // The file changes after decoding: the offered audio is placed, not the new bytes.
    std::fs::write(&wav, b"not audio").unwrap();
    let r = e.execute("file.import_audio", &json!({"path": wav, "at": 960})).unwrap();
    assert_eq!(r["imported"][0]["frames"], 4_800);
    assert_eq!(e.session().tracks.len(), 1);
    assert_eq!(e.session().tracks[0].clips()[0].start, 960);
    assert_eq!(e.session().sources[0].path, wav);
    // Taken once: the next import reads the (now broken) file.
    assert!(e.execute("file.import_audio", &json!({"path": wav})).is_err());

    // Decoded for another rate: ignored, so the broken file is read and refused.
    let good = tone_wav(&dir, "good.wav");
    let other = crate::io::decode_import(&good, rate / 2).unwrap();
    std::fs::write(&good, b"not audio").unwrap();
    e.offer_import(other);
    assert!(e.execute("file.import_audio", &json!({"path": good})).is_err());
    e.drop_offered_imports();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn import_audio_refuses_a_non_audio_target() {
    let dir = std::env::temp_dir().join(format!("sc-import-non-audio-target-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = tone_wav(&dir, "tone.wav");

    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
    let err = e.execute("file.import_audio", &json!({"path": wav, "track": "Keys"})).unwrap_err();
    assert!(err.to_string().contains("audio track"), "{err}");
    assert_eq!(e.session().tracks.len(), 1);
    assert!(e.session().sources.is_empty());
    assert!(e.session().tracks[0].clips().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_session_text_needs_replace_to_overwrite() {
    let dir = std::env::temp_dir().join(format!("sc-export-text-replace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("info.txt");
    let path_str = path.to_string_lossy().into_owned();
    let mut e = Engine::default();
    e.execute("file.export_session_text", &json!({"path": path_str})).unwrap();
    std::fs::write(&path, "keep me").unwrap();
    let err = e.execute("file.export_session_text", &json!({"path": path_str})).unwrap_err();
    assert!(err.to_string().contains("replace: true"), "{err}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me");
    e.execute("file.export_session_text", &json!({"path": path_str, "replace": true})).unwrap();
    assert_ne!(std::fs::read_to_string(&path).unwrap(), "keep me");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn import_audio_honours_new_tracks() {
    let dir = std::env::temp_dir().join(format!("sc-import-new-tracks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = tone_wav(&dir, "tone.wav");

    // Default / new_tracks:true: create a new track even when one is selected.
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Target", "format": "mono"})).unwrap();
    let target = e.session().tracks[0].id;
    e.session_mut().edit.selected_tracks = vec![target];
    e.execute("file.import_audio", &json!({"path": wav, "new_tracks": true})).unwrap();
    assert_eq!(e.session().tracks.len(), 2);
    assert_eq!(e.session().track(target).unwrap().clips().len(), 0);
    assert_eq!(e.session().tracks[1].clips().len(), 1);

    // new_tracks:false with a selected audio track: import onto it.
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Target", "format": "mono"})).unwrap();
    let target = e.session().tracks[0].id;
    e.session_mut().edit.selected_tracks = vec![target];
    e.execute("file.import_audio", &json!({"path": wav, "new_tracks": false})).unwrap();
    assert_eq!(e.session().tracks.len(), 1);
    assert_eq!(e.session().track(target).unwrap().clips().len(), 1);

    // new_tracks:false with no selection and no track: clear error.
    let mut e = Engine::default();
    let err = e.execute("file.import_audio", &json!({"path": wav, "new_tracks": false})).unwrap_err();
    assert!(err.to_string().contains("new_tracks: false"), "{err}");

    // Explicit track wins over new_tracks:true.
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Target", "format": "mono"})).unwrap();
    e.execute("file.import_audio", &json!({"path": wav, "track": "Target", "new_tracks": true})).unwrap();
    assert_eq!(e.session().tracks.len(), 1);
    assert_eq!(e.session().tracks[0].clips().len(), 1);

    // Omitted new_tracks still creates a track on a blank session.
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    assert_eq!(e.session().tracks.len(), 1);
    assert_eq!(e.session().tracks[0].kind, TrackKind::Audio);
    assert_eq!(e.session().tracks[0].format, ChannelFormat::Mono);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn bounce_stems_rejects_unsupported_formats_before_writing() {
    let dir = std::env::temp_dir().join(format!("sc-stems-unsupported-format-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Tone", "format": "mono"})).unwrap();
    let unsupported = dir.join("unknown");
    let unknown_result = e.execute("file.bounce_stems", &json!({"dir": unsupported, "format": "not-a-format", "start": 0, "end": 1}));
    assert!(!dir.join("unknown").exists(), "an unsupported format must not create the output directory");
    let mp3 = dir.join("mp3");
    let mp3_result = e.execute("file.bounce_stems", &json!({"dir": mp3, "format": "mp3", "start": 0, "end": 1}));
    let created_mp3 = dir.join("mp3").exists();
    // Own this directory exclusively; remove any baseline output before the assertions can fail.
    std::fs::remove_dir_all(&dir).unwrap();
    let unknown_err = unknown_result.map(|_| ()).unwrap_err();
    assert!(unknown_err.to_string().contains("cannot write `not-a-format`"), "{unknown_err}");
    assert!(unknown_err.to_string().contains("supported: wav, aiff, flac"), "{unknown_err}");
    let mp3_err = mp3_result.map(|_| ()).unwrap_err();
    assert!(mp3_err.to_string().contains("cannot write `mp3` files (supported: wav, aiff, flac)"), "{mp3_err}");
    assert!(!created_mp3, "Bounce Stems must not gain MP3 as an output format");
}

#[test]
fn bounce_stems_rejects_non_string_formats_before_writing() {
    let dir = std::env::temp_dir().join(format!("sc-stems-format-type-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Tone", "format": "mono"})).unwrap();
    let results: Vec<_> = [json!(null), json!(123), json!(false), json!([]), json!({})]
        .into_iter()
        .enumerate()
        .map(|(index, format)| {
            let stems = dir.join(index.to_string());
            let result = e.execute("file.bounce_stems", &json!({"dir": stems, "format": format, "start": 0, "end": 1}));
            (result, stems.exists())
        })
        .collect();
    std::fs::remove_dir_all(&dir).unwrap();
    for (result, created_output) in results {
        let err = result.map(|_| ()).unwrap_err();
        assert!(err.to_string().contains("`format` must be a string"), "{err}");
        assert!(!created_output, "a non-string format must not create the output directory");
    }
}

#[test]
fn bounce_stems_accepts_explicit_wav_format() {
    let dir = std::env::temp_dir().join(format!("sc-stems-explicit-wav-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let mut e = Engine::default();
    let wav = tone_wav(&dir, "tone.wav");
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    let stems = dir.join("stems");
    let result = e.execute("file.bounce_stems", &json!({"dir": stems, "format": "wav", "start": 0, "end": 32, "dither": false})).unwrap();
    let files = result["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    let path = std::path::Path::new(files[0].as_str().unwrap());
    assert_eq!(path.parent(), Some(stems.as_path()));
    assert_eq!(path.extension().and_then(|extension| extension.to_str()), Some("wav"));
    let (info, audio) = craft_audio::decode(&std::fs::read(path).unwrap(), None).unwrap();
    assert_eq!(info.container, craft_audio::Container::Wav);
    assert_eq!(audio.frames(), 32);
    assert_eq!(audio.channels.len(), e.session().main_format().channels());
    assert!(audio.channels.iter().flatten().any(|sample| sample.abs() > 0.01));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn bounce_refuses_formats_it_cannot_write() {
    let mut e = Engine::default();
    let dir = std::env::temp_dir().join(format!("sc-bounce-ext-{}", std::process::id()));
    assert!(std::fs::create_dir_all(&dir).is_ok());
    for name in ["mix.ogg", "mix.xyz"] {
        let path = dir.join(name);
        let err = e.execute("file.bounce_mix", &json!({"path": path.to_string_lossy(), "start": 0, "end": 480})).map(|_| ()).unwrap_err();
        assert!(err.to_string().contains("supported: "), "{name}: {err}");
        assert!(err.to_string().contains("mp3"), "{name}: {err}");
        assert!(!path.exists(), "{name} must not be written");
    }
    let ok = dir.join("mix.flac");
    assert!(e.execute("file.bounce_mix", &json!({"path": ok.to_string_lossy(), "start": 0, "end": 480})).is_ok());
    assert!(std::fs::remove_dir_all(&dir).is_ok());
}

#[test]
fn bounce_mix_writes_mp3_for_a_supported_output() {
    let dir = std::env::temp_dir().join(format!("sc-bounce-mp3-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = tone_wav(&dir, "tone.wav");
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    let path = dir.join("mix.mp3");
    e.execute("file.bounce_mix", &json!({"path": path.to_string_lossy(), "start": 0, "end": 4800, "fold_down": "stereo"})).unwrap();
    let (info, audio) = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap();
    assert_eq!(info.codec, craft_audio::CodecId::Mp3);
    assert_eq!(audio.channels.len(), 2);
    assert!(audio.channels.iter().flatten().any(|sample| sample.abs() > 0.01));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn bounce_source_renders_the_named_bus() {
    let dir = std::env::temp_dir().join(format!("sc-bounce-source-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = tone_wav(&dir, "tone.wav");
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    let stem = e.session_mut().add_bus("Stem", ChannelFormat::Stereo);
    e.session_mut().add_bus("Empty", ChannelFormat::Stereo);
    let track = e.session().tracks[0].id;
    {
        let tr = e.session_mut().track_mut(track).unwrap();
        let mut send = soundcraft_model::SendSlot::new(soundcraft_model::Route::Bus(stem));
        send.level_db = -12.0;
        tr.mixer.sends[0] = Some(send);
    }
    let bounce = |e: &mut Engine, name: &str, source: Option<&str>| {
        let path = dir.join(name);
        let mut params = json!({"path": path.to_string_lossy(), "start": 0, "end": 4800, "bit_depth": "32f", "dither": false});
        if let Some(source) = source {
            params["source"] = json!(source);
        }
        let value = e.execute("file.bounce_mix", &params).unwrap();
        let peak = value.get("peak_db").and_then(serde_json::Value::as_f64).unwrap_or(0.0);
        (std::fs::read(&path).unwrap(), peak)
    };
    let (main_bytes, main_peak) = bounce(&mut e, "main.wav", None);
    let (named_main, named_peak) = bounce(&mut e, "named-main.wav", Some("main"));
    let (stem_bytes, stem_peak) = bounce(&mut e, "stem.wav", Some("STEM"));
    let (empty_bytes, empty_peak) = bounce(&mut e, "empty.wav", Some("Empty"));
    assert_eq!(main_bytes, named_main);
    assert!((main_peak - named_peak).abs() < 1e-4, "{main_peak} vs {named_peak}");
    assert!(main_peak > -20.0, "{main_peak}");
    assert_ne!(stem_bytes, main_bytes);
    assert!(main_peak - stem_peak > 6.0 && main_peak - stem_peak < 18.0, "main {main_peak} stem {stem_peak}");
    assert_ne!(empty_bytes, main_bytes);
    assert!(empty_peak < -100.0, "{empty_peak}");
    let missing = dir.join("missing.wav");
    let err = e
        .execute("file.bounce_mix", &json!({"path": missing.to_string_lossy(), "source": "NoSuchBus", "start": 0, "end": 4800, "dither": false}))
        .unwrap_err();
    assert!(err.to_string().contains("unknown bus"), "{err}");
    assert!(!missing.exists());
    assert!(std::fs::remove_dir_all(&dir).is_ok());
}

fn remove_media(dir: &std::path::Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = entry.path();
        if p.is_dir() {
            remove_media(&p);
        } else if p.extension().is_some_and(|x| x != "scraft") {
            let _ = std::fs::remove_file(&p);
        }
    }
}

#[test]
fn session_open_reports_missing_media() {
    let mut e = crate::demo::demo_engine();
    let dir = std::env::temp_dir().join(format!("soundcraft-open-missing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("Gone.scraft").to_string_lossy().into_owned();
    e.execute("session.save_as", &json!({"path": path})).unwrap();
    let mut ok = Engine::default();
    assert!(ok.execute("session.open", &json!({"path": path})).unwrap()["missing"].as_array().is_some_and(Vec::is_empty));
    remove_media(&dir);
    let mut r = Engine::default();
    let res = r.execute("session.open", &json!({"path": path})).unwrap();
    assert!(res["missing"].as_array().is_some_and(|m| !m.is_empty()), "{res}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn saving_a_session_without_audio_creates_its_folder() {
    let dir = std::env::temp_dir().join(format!("soundcraft-new-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("Song").join("Song.scraft");
    Engine::default().execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
    assert!(path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

fn tone_engine() -> (Engine, u64) {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Tone", "format": "mono"})).unwrap();
    let track = e.session().tracks[0].id;
    let tone: Vec<f32> = (0..4_800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
    let src = crate::io::add_source(e.session_mut(), "tone", buf, None, soundcraft_model::FileFormat::Wav);
    let id = e.session_mut().new_clip_id();
    crate::edit::place_clip(e.session_mut(), track, soundcraft_model::Clip::audio(id, "tone", src, 0, 0, 4_800));
    e.session_mut().edit.selected_tracks = vec![track];
    (e, track.0)
}

#[test]
fn same_named_clips_export_as_separate_files() {
    let (mut e, track) = tone_engine();
    let first = e.session().tracks[0].clips()[0].id;
    let src = e.session().tracks[0].clips()[0].source().unwrap();
    let second = e.session_mut().new_clip_id();
    crate::edit::place_clip(e.session_mut(), soundcraft_model::TrackId(track), soundcraft_model::Clip::audio(second, "tone", src, 0, 10_000, 4_800));
    for id in [first, second] {
        e.session_mut().find_clip_mut(id).unwrap().name = "Take".into();
    }
    let dir = std::env::temp_dir().join(format!("sc-export-clips-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let n = e.execute("file.export_clips", &json!({"dir": dir.to_string_lossy(), "clips": [first.0, second.0]})).unwrap();
    assert_eq!(n["written"], 2);
    let mut wavs: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    wavs.sort();
    assert_eq!(wavs, vec!["Take-2.wav".to_string(), "Take.wav".to_string()]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn exports_the_selected_clips_and_refuses_an_empty_selection() {
    let mut e = crate::demo::demo_engine();
    let dir = std::env::temp_dir().join(format!("soundcraft-clips-{}", std::process::id()));
    let p = json!({"dir": dir.to_string_lossy()});
    e.execute("edit.select_none", &json!({})).unwrap();
    assert!(e.execute("file.export_clips", &p).is_err());
    e.execute("edit.select", &json!({"tracks": ["Kick"], "start": {"seconds": 10.0}, "end": {"seconds": 11.0}})).unwrap();
    let r = e.execute("file.export_clips", &p).unwrap();
    let files = std::fs::read_dir(&dir).map_or(0, Iterator::count);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(files >= 1 && r["written"] == files, "{r}, {files} files");
}

fn midi_engine() -> Engine {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence};
    use soundcraft_model::{ChannelFormat, Clip, TrackKind};
    let mut s = Session::default();
    let keys = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Keys"));
    let drums = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Drums"));
    let _audio = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Room"));
    let mut keys_seq = Sequence::default();
    keys_seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 480 });
    keys_seq.ctrls.push(CtrlEvent { tick: 10, channel: 0, kind: CtrlKind::Cc(7), value: 90 });
    let mut drum_seq = Sequence::default();
    drum_seq.notes.push(Note { pitch: 36, velocity: 110, release_velocity: 64, channel: 9, start: 0, length: 120 });
    drum_seq.ctrls.push(CtrlEvent { tick: 20, channel: 9, kind: CtrlKind::Cc(11), value: 40 });
    let a = s.new_clip_id();
    let b = s.new_clip_id();
    crate::edit::place_clip(&mut s, keys, Clip::midi(a, "Keys", 0, 48_000, keys_seq));
    crate::edit::place_clip(&mut s, drums, Clip::midi(b, "Drums", 0, 48_000, drum_seq));
    Engine::new(s)
}

fn cc_numbers(bytes: &[u8]) -> Vec<(String, u8, i32)> {
    let smf = soundcraft_midi::read_smf(bytes).unwrap();
    let mut out = Vec::new();
    for t in &smf.tracks {
        for c in &t.sequence.ctrls {
            if let soundcraft_midi::CtrlKind::Cc(n) = c.kind {
                out.push((t.name.clone(), n, c.value));
            }
        }
    }
    out
}

#[test]
fn midi_export_keeps_controllers_and_honours_tracks() {
    let mut e = midi_engine();
    let dir = std::env::temp_dir().join(format!("sc-midi-export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let all = dir.join("all.mid");
    e.execute("file.export_midi", &json!({"path": all.to_string_lossy()})).unwrap();
    let ctrls = cc_numbers(&std::fs::read(&all).unwrap());
    assert!(ctrls.iter().any(|(n, cc, v)| n == "Keys" && *cc == 7 && *v == 90), "{ctrls:?}");
    assert!(ctrls.iter().any(|(n, cc, v)| n == "Drums" && *cc == 11 && *v == 40), "{ctrls:?}");
    assert!(ctrls.iter().all(|(n, _, _)| n != "Room"));

    let keys = dir.join("keys.mid");
    e.execute("file.export_midi", &json!({"path": keys.to_string_lossy(), "tracks": ["Keys"]})).unwrap();
    let ctrls = cc_numbers(&std::fs::read(&keys).unwrap());
    assert_eq!(ctrls.len(), 1, "{ctrls:?}");
    assert_eq!(ctrls[0].0, "Keys");

    let err = e.execute("file.export_midi", &json!({"path": dir.join("nope.mid").to_string_lossy(), "tracks": ["Room"]})).unwrap_err();
    assert!(err.to_string().contains("none of the requested tracks hold MIDI"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn import_surround_creates_a_matching_track() {
    for (channel_count, auto_format, target_format) in
        [(6, ChannelFormat::Surround51, ChannelFormat::Surround51), (12, ChannelFormat::Atmos714, ChannelFormat::Stereo)]
    {
        let channels = (1..=channel_count).map(|ch| vec![0.05 * ch as f32; 32]).collect();
        let buf = AudioBuffer { sample_rate: 48_000, channels };
        let bytes = craft_audio::encode(&buf, &EncodeOptions::default()).unwrap();

        for explicit_format in [None, Some(target_format)] {
            let mut e = Engine::default();
            let target = explicit_format.map(|format| {
                e.execute("track.new", &json!({"name": "Bed", "format": format.label()})).unwrap();
                e.session().tracks[0].id
            });
            let imported = crate::io::import_audio_bytes(&mut e, "bed.wav", &bytes, None, target, 0).unwrap();
            let session = e.session();
            assert_eq!(session.tracks.len(), 1);
            let track = &session.tracks[0];
            assert_eq!(track.format, explicit_format.unwrap_or(auto_format));
            assert_eq!(imported["track"], track.id.0);
            if let Some(target) = target {
                assert_eq!(track.id, target);
            }
            assert_eq!(track.clips().len(), 1);

            assert_eq!(imported["channels"], channel_count);
            assert_eq!(session.sources.len(), 1);
            let audio = session.pool.get(session.sources[0].id).unwrap();
            assert_eq!(audio.buffer.channels.len(), buf.channels.len());
            for (actual, expected) in audio.buffer.channels.iter().zip(&buf.channels) {
                assert_eq!(actual.len(), expected.len());
                assert!(actual.iter().zip(expected).all(|(actual, expected)| (actual - expected).abs() < 1e-3));
            }
        }
    }
}

#[test]
fn repeated_consolidate_keeps_distinct_audio_files() {
    let (mut e, track) = tone_engine();
    e.execute("edit.consolidate", &json!({"track": track, "start": 0, "end": 4800})).unwrap();
    let cid = e.session().tracks[0].clips()[0].id;
    e.execute("clip.gain", &json!({"clip": cid.0, "db": -24.0})).unwrap();
    e.execute("edit.consolidate", &json!({"track": track, "start": 0, "end": 4800})).unwrap();
    let consolidated: Vec<_> = e.session().sources.iter().filter(|s| s.name.contains("consolidated")).map(|s| s.path.clone()).collect();
    assert_eq!(consolidated.len(), 2, "{consolidated:?}");
    assert_ne!(consolidated[0], consolidated[1]);

    let dir = std::env::temp_dir().join(format!("sc-consolidate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Tone.scraft");
    e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
    let mut opened = Engine::default();
    opened.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
    let files: Vec<_> = opened.session().sources.iter().filter(|s| s.name.contains("consolidated")).map(|s| dir.join(&s.path)).collect();
    assert_eq!(files.len(), 2, "{:?}", opened.session().sources);
    let a = std::fs::read(&files[0]).unwrap();
    let b = std::fs::read(&files[1]).unwrap();
    assert_ne!(a, b, "the second consolidation replaced the first file");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_copy_leaves_the_open_session_alone() {
    let (mut e, _) = tone_engine();
    let dir = std::env::temp_dir().join(format!("sc-save-copy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let original = dir.join("Original.scraft");
    e.execute("session.save_as", &json!({"path": original.to_string_lossy()})).unwrap();
    e.execute("track.new", &json!({"count": 1, "name": "Extra", "format": "mono"})).unwrap();
    assert!(e.is_dirty());
    let copy_dir = dir.join("copy");
    std::fs::create_dir_all(&copy_dir).unwrap();
    let copy = copy_dir.join("Copy.scraft");
    e.execute("session.save_copy", &json!({"path": copy.to_string_lossy()})).unwrap();
    assert_eq!(e.path.as_deref(), Some(original.to_string_lossy().as_ref()));
    assert_eq!(e.session().name, "Original");
    assert!(e.is_dirty());
    assert_eq!(e.session().tracks.len(), 2);

    let mut from_original = Engine::default();
    from_original.execute("session.open", &json!({"path": original.to_string_lossy()})).unwrap();
    assert_eq!(from_original.session().tracks.len(), 1);
    let mut from_copy = Engine::default();
    from_copy.execute("session.open", &json!({"path": copy.to_string_lossy()})).unwrap();
    assert_eq!(from_copy.session().tracks.len(), 2);
    assert!(from_copy.session().track_by_name("Extra").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn new_sessions_show_clip_gain_info_and_opened_ones_keep_their_choice() {
    let info = |e: &Engine| e.session().edit.flag("view.clip.gain_info");
    let mut e = Engine::default();
    assert!(info(&e));
    for (id, p) in [("session.new", json!({})), ("session.new", json!({"template": "demo"})), ("session.close", json!({}))] {
        e.execute("view.clip_gain_info", &json!({"value": false})).unwrap();
        e.execute(id, &p).unwrap();
        assert!(info(&e), "{id} {p}");
    }

    let dir = std::env::temp_dir().join(format!("sc-gain-info-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Off.scraft");
    e.execute("view.clip_gain_info", &json!({"value": false})).unwrap();
    e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
    let mut opened = Engine::default();
    opened.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
    assert!(!info(&opened), "opening a session turned its Clip Gain Info back on");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A folder of its own under the temp directory, emptied first.
fn template_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("sc-template-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_saved_template_opens_as_a_new_untitled_session_with_its_tracks_and_no_clips() {
    let dir = template_dir("new");
    let file = dir.join("Band.scraft");
    let mut e = crate::demo::demo_engine();
    let rate = e.session().sample_rate.hz();
    e.execute("session.save_template", &json!({"path": file.to_string_lossy()})).unwrap();
    let names = |e: &Engine| e.session().tracks.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    let tracks = names(&e);
    assert!(!tracks.is_empty() && e.session().tracks.iter().any(|t| !t.clips().is_empty()), "the demo has tracks with clips");

    // Open something else first, saved to a path, so the template visibly replaces it.
    let other = dir.join("Other.scraft");
    let mut opened = Engine::default();
    opened.execute("track.new", &json!({"name": "Old"})).unwrap();
    opened.execute("session.save_as", &json!({"path": other.to_string_lossy()})).unwrap();
    let got = opened.execute("session.new", &json!({"name": "Song B", "template": file.to_string_lossy()})).unwrap();

    let s = opened.session();
    assert_eq!(names(&opened), tracks, "the template's tracks, in order");
    assert!(s.tracks.iter().all(|t| t.playlists.iter().all(|p| p.clips.is_empty())), "no clips");
    assert!(s.sources.is_empty() && s.videos.is_empty());
    assert_eq!(s.name, "Song B", "the requested name, not the template's");
    assert_eq!(s.sample_rate.hz(), rate, "the template's rate when none is asked for");
    assert!(opened.path.is_none(), "the first Save asks where to save");
    assert!(s.folder.is_none());
    assert!(!opened.is_dirty() && !opened.can_undo());
    assert_eq!(got["name"], "Song B");
    // The template itself is untouched by saving the new session elsewhere.
    let before = std::fs::read(&file).unwrap();
    let song = dir.join("Song B.scraft");
    opened.execute("session.save", &json!({"path": song.to_string_lossy()})).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_template_keeps_its_own_rate_and_refuses_a_different_one() {
    let dir = template_dir("rate");
    let file = dir.join("At44.scraft");
    let mut e = Engine::default();
    e.execute("session.new", &json!({"sample_rate": 44_100})).unwrap();
    e.execute("track.new", &json!({"name": "Vox"})).unwrap();
    e.execute("session.save_template", &json!({"path": file.to_string_lossy()})).unwrap();

    let mut opened = Engine::default();
    opened.execute("session.new", &json!({"template": file.to_string_lossy(), "sample_rate": 44_100, "bit_depth": 16})).unwrap();
    assert_eq!(opened.session().sample_rate.hz(), 44_100);
    assert_eq!(opened.session().bit_depth, soundcraft_model::BitDepthSetting::Int16, "an explicit bit depth still applies");
    let err = opened.execute("session.new", &json!({"template": file.to_string_lossy(), "sample_rate": 48_000})).unwrap_err().to_string();
    assert!(err.contains("44100") && err.contains("48000"), "the refusal names both rates: {err}");
    // `null` names no rate; a string is not a rate, and is not taken for the default one.
    opened.execute("session.new", &json!({"template": file.to_string_lossy(), "sample_rate": null})).unwrap();
    assert_eq!(opened.session().sample_rate.hz(), 44_100);
    let err = opened.execute("session.new", &json!({"template": file.to_string_lossy(), "sample_rate": "44100"})).unwrap_err().to_string();
    assert!(err.contains("must be a") && !err.contains("48000"), "{err}");
    // A fraction is not taken for the whole rate it rounds to; the same rate written as a float is.
    let err = opened.execute("session.new", &json!({"template": file.to_string_lossy(), "sample_rate": 44_100.4})).unwrap_err().to_string();
    assert!(err.contains("whole number"), "{err}");
    opened.execute("session.new", &json!({"template": file.to_string_lossy(), "sample_rate": 44_100.0})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_template_that_cannot_be_used_is_refused_and_the_open_session_stays() {
    let dir = template_dir("refused");
    let malformed = dir.join("Broken.scraft");
    std::fs::write(&malformed, b"{ not a session").unwrap();
    let large = dir.join("Large.scraft");
    let mut e = crate::demo::demo_engine();
    e.execute("session.save_template", &json!({"path": large.to_string_lossy()})).unwrap();
    let open = dir.join("Open.scraft");
    e.execute("session.save_as", &json!({"path": open.to_string_lossy()})).unwrap();
    e.execute("mix.mute", &json!({"track": "Kick"})).unwrap();
    let revision = e.revision;
    let before = e.session().to_json().unwrap();

    let missing = dir.join("Missing.scraft");
    let cases = [
        (missing.to_string_lossy().into_owned(), "Missing.scraft"),
        (dir.to_string_lossy().into_owned(), "not a regular file"),
        (malformed.to_string_lossy().into_owned(), "Broken.scraft"),
    ];
    for (path, needle) in cases {
        let err = e.execute("session.new", &json!({"template": path})).unwrap_err().to_string();
        assert!(err.contains("template") && err.contains(needle), "{path}: {err}");
    }
    {
        let _limit = crate::io::SessionLimit::set(100);
        let err = e.execute("session.new", &json!({"template": large.to_string_lossy()})).unwrap_err().to_string();
        assert!(err.contains("too large to open"), "{err}");
    }
    assert_eq!(e.revision, revision, "the open session was not replaced");
    assert_eq!(e.session().to_json().unwrap(), before);
    assert_eq!(e.path.as_deref(), Some(open.to_string_lossy().as_ref()));
    assert!(e.is_dirty(), "the unsaved change is still there");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_template_carries_no_midi_performances_or_selected_clips() {
    let dir = template_dir("midi");
    // A session holding what is kept for its clips and files: an original MIDI performance, a selection, and a
    // Sampler playing one of its sources.
    let mut e = crate::demo::demo_engine();
    let clip = e.session().tracks.iter().flat_map(|t| t.clips()).next().unwrap().id;
    let source = e.session().sources[0].id;
    {
        let s = e.session_mut();
        s.midi_originals.insert(clip.0, soundcraft_midi::Sequence::default());
        s.edit.selected_clips = vec![clip];
        s.edit.selected_sources = vec![source];
        let mut sampler = soundcraft_model::Insert::new("sampler");
        sampler.sample = Some(source);
        s.tracks[0].instrument = Some(sampler);
    }
    let empty = |s: &Session| {
        s.midi_originals.is_empty()
            && s.edit.selected_clips.is_empty()
            && s.edit.selected_sources.is_empty()
            && s.tracks.iter().all(|t| t.instrument.as_ref().is_none_or(|i| i.sample.is_none()))
    };
    // Save As Template leaves them out of the file.
    let template = dir.join("T.scraft");
    e.execute("session.save_template", &json!({"path": template.to_string_lossy()})).unwrap();
    assert!(empty(&Session::from_json(&std::fs::read_to_string(&template).unwrap()).unwrap()), "Save As Template kept them");
    // A full session used as a template doesn't bring them into the new session either.
    let full = dir.join("Full.scraft");
    e.execute("session.save_as", &json!({"path": full.to_string_lossy()})).unwrap();
    assert!(!empty(&Session::from_json(&std::fs::read_to_string(&full).unwrap()).unwrap()), "the full session has them");
    let mut opened = Engine::default();
    opened.execute("session.new", &json!({"template": full.to_string_lossy()})).unwrap();
    assert!(empty(opened.session()), "the new session kept them");
    assert!(opened.session().tracks[0].instrument.is_some(), "the Sampler itself is part of the template");
    let _ = std::fs::remove_dir_all(&dir);
}
