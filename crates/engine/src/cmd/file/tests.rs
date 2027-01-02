use super::*;
use crate::Engine;
use craft_audio::{AudioBuffer, EncodeOptions};
use soundcraft_model::{ChannelFormat, Route};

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
        move || crate::io::decode_import(&wav, rate, crate::SrcQuality::Better, u64::MAX)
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
    let other = crate::io::decode_import(&good, rate / 2, crate::SrcQuality::Better, u64::MAX).unwrap();
    std::fs::write(&good, b"not audio").unwrap();
    e.offer_import(other);
    assert!(e.execute("file.import_audio", &json!({"path": good})).is_err());
    e.drop_offered_imports();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The app reads a session on a worker thread and hands it over; the command then only puts it in
/// place, the same as when it reads the file itself.
#[test]
fn session_open_places_a_session_read_by_a_worker() {
    use crate::io::{OpenProgress, OpenRequest};
    let dir = std::env::temp_dir().join(format!("sc-open-offered-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (song, other) = (dir.join("Song.scraft"), dir.join("Other.scraft"));
    crate::demo::demo_engine().execute("session.save", &json!({"path": song})).unwrap();
    Engine::default().execute("session.save", &json!({"path": other})).unwrap();
    let mut plain = Engine::default();
    let expected = plain.execute("session.open", &json!({"path": song})).unwrap();

    let mut e = Engine::default();
    let (request, progress) = (OpenRequest::new(&e, &song), std::sync::Arc::new(OpenProgress::default()));
    assert_eq!((progress.sources(), progress.fraction()), (None, 0.0));
    let watched = std::sync::Arc::clone(&progress);
    let loaded = std::thread::spawn(move || request.read(&watched)).join().unwrap().unwrap();
    assert!(progress.sources().is_some_and(|(done, all)| done == all && all > 0));
    assert_eq!(progress.fraction(), 1.0);
    e.offer_session(loaded);
    // Another session's file is read, not swapped for the one offered.
    e.execute("session.open", &json!({"path": other})).unwrap();
    assert!(e.session().tracks.is_empty());
    std::fs::write(&song, b"not a session").unwrap();
    assert_eq!(e.execute("session.open", &json!({"path": song})).unwrap(), expected);
    assert_eq!(e.session().tracks, plain.session().tracks);
    assert_eq!((&e.path, &e.session().folder), (&plain.path, &plain.session().folder));
    assert!(e.session().sources.iter().all(|x| e.session().pool.contains(x.id)));
    assert!(!e.is_dirty());
    // Taken once: the next open reads the (now broken) file.
    assert!(e.execute("session.open", &json!({"path": song})).is_err());

    let progress = OpenProgress::default();
    progress.cancel();
    let stopped = OpenRequest::new(&e, &other).read(&progress).err().unwrap().to_string();
    assert!(stopped.contains("cancelled"), "{stopped}");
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

/// The exports and a track preset write over an existing file only with `replace: true`.
#[test]
fn exports_need_replace_to_overwrite() {
    let dir = std::env::temp_dir().join(format!("sc-export-replace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut e = crate::demo::demo_engine();
    let clip = e.session().track_by_name("Kick").unwrap().clips()[0].id;
    e.execute("edit.select", &json!({"tracks": ["Kick"], "clips": [clip.0]})).unwrap();
    for (id, written) in [
        ("file.export_midi", "midi"),
        ("file.export_sibelius", "score"),
        ("file.send_to_sibelius", "sent"),
        ("file.print_score", "page"),
        // This one adds its extension to a name that has none.
        ("file.export_clip_groups", "clips.scgrp"),
        ("track.save_preset", "preset"),
    ] {
        let file = dir.join(written);
        let path = file.with_extension("");
        e.execute(id, &json!({"path": path})).unwrap();
        std::fs::write(&file, "keep me").unwrap();
        let err = e.execute(id, &json!({"path": path})).unwrap_err();
        assert!(err.to_string().contains("replace: true"), "{id}: {err}");
        assert_eq!(std::fs::read(&file).unwrap(), b"keep me", "{id}");
        e.execute(id, &json!({"path": path, "replace": true})).unwrap();
        assert_ne!(std::fs::read(&file).unwrap(), b"keep me", "{id}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Windows: exporting over a file this user may write works where they may not change who else may,
/// as in a shared folder with "Change" rights. Only the new file is left.
#[cfg(windows)]
#[test]
fn exports_replace_a_file_whose_access_list_cannot_be_changed() {
    let dir = std::env::temp_dir().join(format!("sc-export-no-access-change-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let folder = crate::io::access_for_tests::folder_without_change_of_access(&dir, "shared");
    let mut e = crate::demo::demo_engine();
    let clip = e.session().track_by_name("Kick").unwrap().clips()[0].id;
    e.execute("edit.select", &json!({"tracks": ["Kick"], "clips": [clip.0]})).unwrap();
    for (id, name) in [("file.export_clip_groups", "Take.scgrp"), ("file.export_midi", "Take.mid"), ("file.export_session_text", "Take.txt")] {
        let (file, plain) = (folder.join(name), dir.join(name));
        e.execute(id, &json!({"path": plain})).unwrap();
        std::fs::write(&file, "keep me").unwrap();
        e.execute(id, &json!({"path": file, "replace": true})).unwrap_or_else(|err| panic!("{id}: {err}"));
        assert_eq!(std::fs::read(&file).unwrap().len(), std::fs::read(&plain).unwrap().len(), "{id}");
        let left = std::fs::read_dir(&folder).unwrap().filter(|f| f.as_ref().unwrap().path().extension().is_some_and(|x| x == "part")).count();
        assert_eq!(left, 0, "{id} left a copy");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A clip group's audio goes to a folder that another group can share, where the same source has the same file
/// name. What is there stays, and audio that is there already isn't written again.
#[test]
fn exporting_a_clip_group_leaves_the_audio_of_another_alone() {
    let dir = std::env::temp_dir().join(format!("sc-export-group-audio-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut e = crate::demo::demo_engine();
    let clip = e.session().track_by_name("Kick").unwrap().clips()[0].id;
    let mut export = |name: &str, replace: bool| {
        e.execute("file.export_clip_groups", &json!({"path": dir.join(name), "clips": [clip.0], "replace": replace})).unwrap()
    };
    let audio = || std::fs::read_dir(dir.join("Take Audio")).unwrap().map(|f| f.unwrap().path()).collect::<Vec<_>>();
    export("Take.scgrp", false);
    let [wav] = audio().try_into().unwrap();
    export("Take.scgrp", true);
    assert_eq!(audio(), std::slice::from_ref(&wav));
    std::fs::write(&wav, "another group's audio").unwrap();
    export("Take.out", false);
    assert_eq!(std::fs::read(&wav).unwrap(), b"another group's audio");
    let import = |name: &str| Engine::default().execute("file.import_clip_groups", &json!({"path": dir.join(name), "at": 0}));
    assert!(import("Take.out").is_ok(), "the group doesn't name the audio it wrote");
    assert!(import("Take.scgrp").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Without a path a score goes to a temporary file of the session's name, which the next one replaces.
#[test]
fn a_score_sent_without_a_path_goes_to_the_same_file_again() {
    let mut e = crate::demo::demo_engine();
    e.session_mut().name = format!("sc-send-score-{}", std::process::id());
    let first = e.execute("file.send_to_sibelius", &json!({})).unwrap();
    assert_eq!(e.execute("file.send_to_sibelius", &json!({})).unwrap(), first);
    std::fs::remove_file(first["path"].as_str().unwrap()).unwrap();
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
    let stems = dir.join("stems");
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Tone", "format": "mono"})).unwrap();
    let result = e.execute("file.bounce_stems", &json!({"dir": stems, "format": "not-a-format", "start": 0, "end": 1}));
    let created_output = stems.exists();
    // Own this directory exclusively; remove any baseline output before the assertion can fail.
    std::fs::remove_dir_all(&dir).unwrap();
    let err = result.map(|_| ()).unwrap_err();
    assert!(err.to_string().contains("cannot write `not-a-format`"), "{err}");
    assert!(err.to_string().contains("supported: wav"), "{err}");
    assert!(!created_output, "an unsupported format must not create the output directory");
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
    for name in ["mix.mp3", "mix.ogg", "mix.xyz"] {
        let path = dir.join(name);
        let err = e.execute("file.bounce_mix", &json!({"path": path.to_string_lossy(), "start": 0, "end": 480})).map(|_| ()).unwrap_err();
        assert!(err.to_string().contains("supported: wav"), "{name}: {err}");
        assert!(!path.exists(), "{name} must not be written");
    }
    let ok = dir.join("mix.flac");
    assert!(e.execute("file.bounce_mix", &json!({"path": ok.to_string_lossy(), "start": 0, "end": 480})).is_ok());
    assert!(std::fs::remove_dir_all(&dir).is_ok());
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

/// Missing audio is named by its old folder in the saved copy. A folder whose name isn't Unicode can't be
/// written as text without naming another file, so that save is refused and nothing is written.
#[test]
fn saving_missing_audio_from_a_folder_that_is_not_unicode_is_refused() {
    #[cfg(unix)]
    let name: std::ffi::OsString = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"old-\xff").to_os_string();
    #[cfg(windows)]
    let name: std::ffi::OsString = std::os::windows::ffi::OsStringExt::from_wide(&[0x6F, 0xD800]);
    #[cfg(not(any(unix, windows)))]
    return;
    let root = std::env::temp_dir().join(format!("soundcraft-save-non-unicode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (mut e, _) = tone_engine();
    e.execute("session.save_as", &json!({"path": root.join("old").join("S.scraft").to_string_lossy()})).unwrap();
    let old = root.join(name);
    if std::fs::rename(root.join("old"), &old).is_err() {
        // The file system takes no such name here.
        let _ = std::fs::remove_dir_all(&root);
        return;
    }
    remove_media(&old);
    let mut r = Engine::default();
    crate::io::open_session(&mut r, old.join("S.scraft")).unwrap();
    let copy = root.join("new").join("S.scraft");
    let err = crate::io::save_session_copy(&mut r, &copy.to_string_lossy()).unwrap_err();
    assert!(err.to_string().contains("not valid Unicode"), "{err}");
    assert!(!copy.exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn session_open_refuses_to_discard_unsaved_changes() {
    let dir = std::env::temp_dir().join(format!("soundcraft-open-dirty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Song.scraft").to_string_lossy().into_owned();
    let mut e = Engine::default();
    e.execute("session.save_as", &json!({"path": path})).unwrap();
    e.execute("track.new", &json!({"count": 1, "name": "Keys", "format": "mono"})).unwrap();
    assert!(e.is_dirty());

    let err = e.execute("session.open", &json!({"path": path})).unwrap_err();
    assert!(err.to_string().contains("unsaved changes"), "{err}");
    assert!(e.is_dirty());
    assert_eq!(e.session().tracks.len(), 1, "the dirty session must not have been replaced");

    for malformed in [json!("true"), json!(1), json!(null)] {
        let err = e.execute("session.open", &json!({"path": path, "replace": malformed})).unwrap_err().to_string();
        assert!(err.contains("`replace` must be true or false"), "{err}");
        assert!(e.is_dirty());
        assert_eq!(e.session().tracks.len(), 1, "a malformed `replace` must not have replaced the dirty session");
    }

    e.execute("session.open", &json!({"path": path, "replace": true})).unwrap();
    assert!(!e.is_dirty());
    assert_eq!(e.session().tracks.len(), 0);
    // A clean session opens whatever `replace` holds: the flag only matters when there is something to discard.
    e.execute("session.open", &json!({"path": path, "replace": "true"})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Revert puts the saved session in place of the open one, so it throws the changes away as Open does.
#[test]
fn revert_refuses_to_discard_unsaved_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Song.scraft");
    let mut e = Engine::default();
    e.execute("session.save_as", &json!({"path": path})).unwrap();
    e.execute("session.revert", &json!({})).unwrap_or_else(|err| panic!("a session without changes: {err}"));
    e.execute("track.new", &json!({"name": "Keys"})).unwrap();

    let err = e.execute("session.revert", &json!({})).unwrap_err().to_string();
    assert!(err.contains("unsaved changes") && err.contains("`replace: true`"), "{err}");
    assert!(e.session().track_by_name("Keys").is_some() && e.can_undo() && e.is_dirty(), "the session and its history are kept");

    let err = e.execute("session.revert", &json!({"replace": "true"})).unwrap_err().to_string();
    assert!(err.contains("`replace` must be true or false"), "{err}");
    e.execute("session.revert", &json!({"replace": true})).unwrap();
    assert!(e.session().tracks.is_empty() && !e.is_dirty());
}

/// New and Close put another session in place of the open one, as Open does (#3446).
#[test]
fn new_and_close_refuse_to_discard_unsaved_changes() {
    for (id, params) in [("session.new", json!({"name": "Next"})), ("session.close", json!({}))] {
        let mut e = Engine::default();
        e.execute(id, &params).unwrap_or_else(|err| panic!("{id} on a session without changes: {err}"));
        e.execute("track.new", &json!({"name": "Keys"})).unwrap();

        let err = e.execute(id, &params).unwrap_err().to_string();
        assert!(err.contains("unsaved changes"), "{id}: {err}");
        assert!(e.session().track_by_name("Keys").is_some() && e.can_undo(), "{id} kept the session and its history");

        let mut discard = params.clone();
        discard["replace"] = json!("true");
        let err = e.execute(id, &discard).unwrap_err().to_string();
        assert!(err.contains("`replace` must be true or false"), "{id}: {err}");
        discard["replace"] = json!(true);
        e.execute(id, &discard).unwrap();
        assert!(e.session().tracks.is_empty() && !e.is_dirty(), "{id}");
    }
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

/// The tone raised over full scale as clip `Hot`, and the same tone as it was on a track of `width`.
fn hot_and_quiet(width: &str) -> (Engine, serde_json::Value) {
    let (mut e, _) = tone_engine();
    let clip = e.session().tracks[0].clips()[0].clone();
    e.execute("clip.gain", &json!({"clips": [clip.id.0], "db": 12.0})).unwrap();
    e.session_mut().find_clip_mut(clip.id).unwrap().name = "Hot".into();
    e.execute("track.new", &json!({"count": 1, "name": "Wide", "format": width})).unwrap();
    let track = e.session().tracks.iter().find(|t| t.name == "Wide").unwrap().id;
    let id = e.session_mut().new_clip_id();
    crate::edit::place_clip(e.session_mut(), track, soundcraft_model::Clip::audio(id, "Quiet", clip.source().unwrap(), 0, 0, 4_800));
    (e, json!([clip.id.0, id.0]))
}

#[test]
fn a_clip_over_full_scale_is_kept_in_float_and_counted_when_cut_off() {
    let (mut e, clips) = hot_and_quiet("stereo");
    let tmp = tempfile::tempdir().unwrap();
    for (format, depth, clipped) in [("wav", "24", 1), ("flac", "16", 1), ("wav", "32f", 0), ("aiff", "32f", 0)] {
        let dir = tmp.path().join(format!("{format}{depth}"));
        let mut p = json!({"dir": dir.to_string_lossy(), "clips": clips, "format": format, "bit_depth": depth});
        if (format, depth) == ("wav", "24") {
            p = json!({"dir": dir.to_string_lossy(), "clips": clips, "format": null, "bit_depth": null});
        }
        let r = e.execute("file.export_clips", &p).unwrap();
        assert_eq!((&r["written"], &r["clipped"]), (&json!(2), &json!(clipped)), "{format} {depth}");
        let ext = craft_audio::encode_format_for(format).unwrap().extension();
        let bytes = std::fs::read(dir.join(format!("Hot.{ext}"))).unwrap();
        assert!(bytes.starts_with(match format {
            "wav" => b"RIFF",
            "aiff" => b"FORM",
            _ => b"fLaC",
        }));
        let (_, audio) = craft_audio::decode(&bytes, None).unwrap();
        let peak = audio.channels[0].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert_eq!(peak > 1.0, clipped == 0, "{format} {depth}: {peak}");
    }
}

#[test]
fn a_clip_export_the_format_cannot_hold_writes_nothing() {
    let (mut e, clips) = hot_and_quiet("7.1.4");
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("clips");
    for extra in [json!({"format": "nope"}), json!({"bit_depth": 20}), json!({"format": "flac", "bit_depth": "32f"}), json!({"format": "flac"})] {
        let mut p = json!({"dir": dir.to_string_lossy(), "clips": clips});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        assert!(e.execute("file.export_clips", &p).is_err(), "{extra}");
        assert!(!dir.exists(), "{extra}");
    }
}

#[test]
fn an_exported_clip_does_not_contain_a_clip_that_overlaps_it() {
    let (mut e, track) = tone_engine();
    let first = e.session().tracks[0].clips()[0].id;
    let src = e.session().tracks[0].clips()[0].source().unwrap();
    let second = e.session_mut().new_clip_id();
    // pushed directly: place_clip would trim the first clip, and overlaps come from imports and takes over locked clips
    let overlapping = soundcraft_model::Clip::audio(second, "other", src, 0, 2_400, 4_800);
    if let Some(pl) = e.session_mut().track_mut(soundcraft_model::TrackId(track)).and_then(|t| t.playlist_mut()) {
        pl.clips.push(overlapping);
        pl.sort();
    }
    e.session_mut().find_clip_mut(first).unwrap().name = "Alone".into();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    e.execute("file.export_clips", &json!({"dir": dir.to_string_lossy(), "clips": [first.0]})).unwrap();
    let bytes = std::fs::read(dir.join("Alone.wav")).unwrap();
    let (_, decoded) = craft_audio::decode(&bytes, None).unwrap();
    let expected: Vec<f32> = (0..4_800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    let got = &decoded.channels[0];
    assert_eq!(got.len(), expected.len());
    assert!(got.iter().zip(&expected).all(|(a, b)| (a - b).abs() < 1e-3), "overlapping clip leaked into the file");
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

/// A file that doesn't name its speakers: its track has a channel for each of the file's, or the import says
/// that some aren't heard.
#[test]
fn no_channel_of_an_imported_file_is_left_out_silently() {
    for channels in 1..=65 {
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 32]; channels] };
        let unnamed = craft_audio::ChannelLayout::from_mask_and_channels(0, u16::try_from(channels).unwrap());
        let bytes = craft_audio::encode(&buf, &EncodeOptions::default().with_layout(unnamed)).unwrap();
        let mut e = Engine::default();
        let r = crate::io::import_audio_bytes(&mut e, "bed.wav", &bytes, None, None, 0).unwrap();
        let format = e.session().tracks[0].format;
        if ChannelFormat::ALL.iter().any(|f| f.channels() == channels) {
            assert_eq!(format.channels(), channels, "{}", format.label());
            assert!(r["warning"].is_null(), "{r}");
        } else {
            let heard = format!("only the first {} ", format.channels());
            assert!(r["warning"].as_str().is_some_and(|w| w.contains(&channels.to_string()) && w.contains(&heard)), "{r}");
            assert_eq!(e.messages.last().map(String::as_str), r["warning"].as_str(), "it is shown too");
        }
    }
}

#[test]
fn an_imported_file_gets_a_track_with_the_speakers_it_names() {
    let imported = |mask: u32, channels: usize| {
        let layout = craft_audio::ChannelLayout::from_mask_and_channels(mask, u16::try_from(channels).unwrap());
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 32]; channels] };
        let bytes = craft_audio::encode(&buf, &EncodeOptions::default().with_layout(layout)).unwrap();
        let mut e = Engine::default();
        crate::io::import_audio_bytes(&mut e, "bed.wav", &bytes, None, None, 0).unwrap();
        e.session().tracks[0].format
    };
    // A WAV file names one speaker per channel, except those of Ambisonics and the .6 beds. 6.1 is
    // also what seven channels without names are read as, so it isn't taken at its word.
    let named = |f: &ChannelFormat| f.channel_mask().count_ones() as usize == f.channels() && *f != ChannelFormat::Surround61;
    for format in ChannelFormat::ALL.into_iter().filter(named) {
        assert_eq!(imported(format.channel_mask(), format.channels()), format, "as a bounce in this format is written");
    }
    // A bed with its surrounds named as sides is no format of its own, with or without heights.
    assert_eq!(imported(0x60F, 6), ChannelFormat::Surround51);
    assert_eq!(imported(0x560F, 8), ChannelFormat::Atmos512);
    assert_eq!(imported(0x2_D60F, 10), ChannelFormat::Atmos514);
}

/// Export Clips and Save name a file's speakers from its channel count alone: seven are named as 6.1.
#[test]
fn a_7_0_clip_comes_back_as_7_0() {
    let dir = std::env::temp_dir().join(format!("sc-7-0-back-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let layout = craft_audio::ChannelLayout::from_mask(ChannelFormat::Surround70.channel_mask());
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 4_800]; 7] };
    std::fs::write(dir.join("bed.wav"), craft_audio::encode(&buf, &EncodeOptions::default().with_layout(layout)).unwrap()).unwrap();
    let mut e = Engine::default();
    let clip = e.execute("file.import_audio", &json!({"path": dir.join("bed.wav")})).unwrap()["imported"][0]["clip"].clone();
    e.execute("file.export_clips", &json!({"dir": dir.join("Out"), "clips": [clip]})).unwrap();
    e.execute("session.save_as", &json!({"path": dir.join("Song.scraft")})).unwrap();
    for folder in ["Out", "Audio Files"] {
        let file = std::fs::read_dir(dir.join(folder)).unwrap().next().unwrap().unwrap().path();
        e.execute("file.import_audio", &json!({"path": file})).unwrap();
    }
    let formats: Vec<_> = e.session().tracks.iter().map(|t| t.format).collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(formats, [ChannelFormat::Surround70; 3], "the import, its export, its file in the session");
}

#[test]
fn a_file_placed_on_a_new_track_gets_the_format_an_import_gives_it() {
    for channel_count in [1, 2, 6, 12] {
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 32]; channel_count] };
        let bytes = craft_audio::encode(&buf, &EncodeOptions::default()).unwrap();
        let mut e = Engine::default();
        let imported = crate::io::import_audio_bytes(&mut e, "bed.wav", &bytes, None, None, 0).unwrap();
        e.execute("clip.place_source", &json!({"source": imported["source"]})).unwrap();
        let [first, placed] = e.session().tracks.as_slice() else { panic!("{channel_count} channels: expected a second track") };
        assert_eq!(placed.format, first.format, "{channel_count} channels");
        assert_eq!(placed.format.channels(), channel_count, "every channel has a place on the track");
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
    for (id, p) in [
        ("session.new", json!({"replace": true})),
        ("session.new", json!({"template": "demo", "replace": true})),
        ("session.close", json!({"replace": true})),
    ] {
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

/// Two seconds of a stereo tone at 44.1 kHz as FLAC: a compressed file that is "long" once a test
/// lowers the import limit (issue #675).
fn tone_flac(dir: &std::path::Path, name: &str) -> String {
    let left: Vec<f32> = (0..88_200).map(|i| (i as f32 * 0.03).sin() * 0.3).collect();
    let right: Vec<f32> = left.iter().map(|v| -v * 0.5).collect();
    let buf = AudioBuffer { sample_rate: 44_100, channels: vec![left, right] };
    let bytes = craft_audio::encode(&buf, &EncodeOptions::new(craft_audio::EncodeFormat::Flac)).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path.to_string_lossy().into_owned()
}

fn fresh_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("sc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A folder of its own under the temp directory, emptied first.
fn template_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("sc-template-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn files_in(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir).map_or(0, |d| d.count())
}

/// Issue #675: a compressed file whose audio would not fit the in-memory import limit is decoded a
/// block at a time into a WAV in the session's Audio Files folder and played from there, with the
/// same samples an in-memory import gives.
#[test]
fn a_compressed_import_too_long_for_memory_is_converted_to_a_file_played_from_disk() {
    let dir = fresh_dir("import-large");
    let flac = tone_flac(&dir, "long.flac");
    let rate = 48_000;
    let whole = crate::io::decode_import(&flac, rate, crate::SrcQuality::Better, u64::MAX).unwrap();
    let large = crate::io::LargeImport { dir: dir.join("Audio Files"), owner_only: false, cancel: Default::default(), named: Default::default() };
    let _limit = crate::io::ImportLimit::set(whole.frames() * 2 / 4);
    // Refused as before when there is nowhere to convert it to.
    assert!(crate::io::decode_import(&flac, rate, crate::SrcQuality::Better, u64::MAX).is_err());
    let d = crate::io::decode_import_into(&flac, rate, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    assert_eq!(d.frames(), whole.frames());
    assert_eq!(files_in(&large.dir), 1);

    let mut e = Engine::default();
    e.offer_import(d);
    let r = e.execute("file.import_audio", &json!({"path": flac})).unwrap();
    assert_eq!(r["imported"][0]["frames"], whole.frames());
    let src = &e.session().sources[0];
    assert!(std::path::Path::new(&src.path).starts_with(&large.dir), "the source plays the converted file: {}", src.path);
    let audio = e.session().pool.get(src.id).unwrap();
    assert!(soundcraft_mix::streamed(audio).is_some(), "played from disk");
    assert!(audio.buffer.channels.iter().all(Vec::is_empty), "no samples held in memory");
    let played = soundcraft_mix::whole(audio).unwrap();
    let held = &whole.audio.buffer;
    assert_eq!(played.buffer.channels.len(), held.channels.len());
    for (a, b) in played.buffer.channels.iter().zip(&held.channels) {
        assert_eq!(a.len(), b.len());
        assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1e-6), "the converted file holds the in-memory import's samples");
    }
    drop(_limit);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Files that fit in memory import as before: nothing is written.
#[test]
fn a_short_compressed_import_stays_in_memory() {
    let dir = fresh_dir("import-short");
    let flac = tone_flac(&dir, "short.flac");
    let large = crate::io::LargeImport { dir: dir.join("Audio Files"), owner_only: false, cancel: Default::default(), named: Default::default() };
    let d = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    assert!(!large.dir.exists());
    assert!(soundcraft_mix::streamed(&d.audio).is_none());
    assert!(d.audio.frames() > 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Without the app (CLI, MCP), `file.import_audio` converts a long file into a saved session's
/// own Audio Files folder, and saving keeps that file instead of writing the audio again. A
/// session never saved has no folder to convert into, so the file is refused with the reason.
#[test]
fn import_audio_converts_a_long_file_into_the_saved_sessions_folder() {
    let dir = fresh_dir("import-large-cmd");
    let flac = tone_flac(&dir, "long.flac");
    let _limit = crate::io::ImportLimit::set(10_000);
    let mut e = Engine::default();
    let err = e.execute("file.import_audio", &json!({"path": flac})).unwrap_err().to_string();
    assert!(err.contains("too large") || err.contains("limit"), "{err}");
    let session = dir.join("Song").join("Song.scraft");
    crate::io::save_session(&mut e, &session.to_string_lossy()).unwrap();
    let audio_dir = dir.join("Song").join("Audio Files");
    e.execute("file.import_audio", &json!({"path": flac})).unwrap();
    assert_eq!(files_in(&audio_dir), 1);
    crate::io::save_session(&mut e, &session.to_string_lossy()).unwrap();
    assert_eq!(files_in(&audio_dir), 1, "saving keeps the converted file");
    assert!(e.session().sources[0].path.starts_with("Audio Files/"), "{}", e.session().sources[0].path);
    drop(_limit);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `tone_flac` with its header's sample count cleared, as a stream written without knowing its
/// length leaves it: the file no longer says how long it is.
fn unknown_length_flac(dir: &std::path::Path, name: &str) -> String {
    let path = tone_flac(dir, name);
    let mut bytes = std::fs::read(&path).unwrap();
    // "fLaC", the block header, then STREAMINFO: the 36-bit sample count ends at byte 26.
    assert_eq!(&bytes[..4], b"fLaC");
    bytes[21] &= 0xF0;
    bytes[22..26].fill(0);
    std::fs::write(&path, bytes).unwrap();
    let dec = craft_audio::Decoder::open(std::sync::Arc::new(std::fs::File::open(&path).unwrap()), Some("flac"), &Default::default()).unwrap();
    assert!(!dec.length_known(), "the test file still says how long it is");
    path
}

fn large_in(dir: &std::path::Path) -> crate::io::LargeImport {
    crate::io::LargeImport { dir: dir.join("Audio Files"), owner_only: false, cancel: Default::default(), named: Default::default() }
}

fn same_samples(a: &AudioBuffer, b: &AudioBuffer) -> bool {
    a.channels.len() == b.channels.len()
        && a.channels.iter().zip(&b.channels).all(|(x, y)| x.len() == y.len() && x.iter().zip(y).all(|(p, q)| (p - q).abs() <= 1e-6))
}

/// A file that does not say how long it is decodes into memory while it fits, giving what an
/// in-memory import gives, and into a file played from disk once it outgrows the limit, instead
/// of decoding up to the limit in memory first.
#[test]
fn a_compressed_import_of_unknown_length_moves_to_a_file_once_it_outgrows_memory() {
    let dir = fresh_dir("import-unknown");
    let flac = unknown_length_flac(&dir, "stream.flac");
    let rate = 48_000;
    let whole = crate::io::decode_import(&flac, rate, crate::SrcQuality::Better, u64::MAX).unwrap();
    let large = large_in(&dir);

    let held = crate::io::decode_import_into(&flac, rate, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    assert!(!large.dir.exists(), "a file that fits is not written");
    assert!(soundcraft_mix::streamed(&held.audio).is_none());
    assert!(same_samples(&held.audio.buffer, &whole.audio.buffer), "held in memory as an in-memory import is");

    let _limit = crate::io::ImportLimit::set(whole.frames() * 2 / 3);
    let d = crate::io::decode_import_into(&flac, rate, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    assert_eq!(files_in(&large.dir), 1);
    assert!(soundcraft_mix::streamed(&d.audio).is_some(), "played from disk");
    let played = soundcraft_mix::whole(&d.audio).unwrap();
    assert!(same_samples(&played.buffer, &whole.audio.buffer), "the file holds the in-memory import's samples");
    drop(_limit);
    drop((d, played));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A converted file whose clip is never placed (the import was dropped, or decoded again for
/// another session) is removed rather than left in the session's folder.
#[test]
fn a_converted_file_that_is_never_placed_is_removed() {
    let dir = fresh_dir("import-dropped");
    let flac = tone_flac(&dir, "long.flac");
    let large = large_in(&dir);
    let _limit = crate::io::ImportLimit::set(10_000);
    let d = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    assert_eq!(files_in(&large.dir), 1);
    let copy = d.clone();
    drop(d);
    assert_eq!(files_in(&large.dir), 1, "a copy still holds it");
    let mut e = Engine::default();
    e.offer_import(copy);
    e.drop_offered_imports();
    assert_eq!(files_in(&large.dir), 0, "dropped unplaced, it is removed");

    // Placed, it stays.
    let d = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    e.offer_import(d);
    e.execute("file.import_audio", &json!({"path": flac})).unwrap();
    e.drop_offered_imports();
    assert_eq!(files_in(&large.dir), 1);
    drop(_limit);
    drop(e);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An import of several files that fails part way keeps none of them, so a file it converted is
/// removed with the clips it would have placed.
#[test]
fn a_failed_import_removes_the_files_it_converted() {
    let dir = fresh_dir("import-partial");
    let flac = tone_flac(&dir, "long.flac");
    let missing = dir.join("missing.flac").to_string_lossy().into_owned();
    let media = dir.join("Audio Files");
    let _limit = crate::io::ImportLimit::set(10_000);
    let mut e = Engine { path: Some(dir.join("song.scs").to_string_lossy().into_owned()), ..Default::default() };
    assert!(e.execute("file.import_audio", &json!({"paths": [flac, missing]})).is_err());
    assert!(e.session().sources.is_empty());
    assert_eq!(files_in(&media), 0, "nothing plays the converted file");

    e.execute("file.import_audio", &json!({"paths": [flac]})).unwrap();
    assert_eq!(files_in(&media), 1, "imported, it stays");
    drop(_limit);
    drop(e);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A long import in a session never saved plays from a file in the unsaved session's folder.
/// Saving to a folder of its own copies that file into the new Audio Files a block at a time,
/// never decoding it whole, and the saved folder opens on its own copy.
#[test]
fn saving_a_long_import_elsewhere_copies_its_file_without_decoding_it_whole() {
    let dir = fresh_dir("import-save-elsewhere");
    let flac = tone_flac(&dir, "long.flac");
    let held = crate::io::decode_import(&flac, 48_000, crate::SrcQuality::Better, u64::MAX).unwrap();
    let _limit = crate::io::ImportLimit::set(10_000);
    let mut e = Engine::default();
    let unsaved = dir.join("unsaved");
    let large = crate::io::LargeImport::for_session(&e, Some(&unsaved)).unwrap();
    let d = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    e.offer_import(d);
    e.execute("file.import_audio", &json!({"path": flac})).unwrap();
    let id = e.session().sources[0].id;
    let first = soundcraft_mix::streamed(e.session().pool.get(id).unwrap()).unwrap();
    assert!(first.path().starts_with(&unsaved), "{}", first.path().display());

    let _threshold = crate::io::StreamThreshold::set(1);
    let song = dir.join("Song");
    let path = song.join("Song.scraft").to_string_lossy().into_owned();
    crate::io::save_session(&mut e, &path).unwrap();
    assert_eq!(first.whole_reads(), 0, "the save never held the whole take in memory");
    assert_eq!(files_in(&song.join("Audio Files")), 1);
    assert!(e.session().sources[0].path.starts_with("Audio Files/"), "{}", e.session().sources[0].path);
    drop(first);

    let mut r = Engine::default();
    assert_eq!(crate::io::open_session(&mut r, &path).unwrap(), Vec::<String>::new());
    let audio = r.session().pool.get(r.session().sources[0].id).unwrap();
    let copy = soundcraft_mix::streamed(audio).expect("played from disk");
    assert!(copy.path().starts_with(song.join("Audio Files")), "{}", copy.path().display());
    assert!(same_samples(&soundcraft_mix::whole(audio).unwrap().buffer, &held.audio.buffer), "the copy holds the imported audio");
    drop((_threshold, _limit, e, r));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A long import, converted into the session's folder or copied there by Save, doesn't take the name
/// of a file the session is missing: the missing file's clips would play the import.
#[test]
fn a_long_import_gets_another_name_than_a_missing_file() {
    let dir = fresh_dir("import-missing-name");
    let flac = tone_flac(&dir, "long.flac");
    let path = dir.join("Song/Song.scraft").to_string_lossy().into_owned();
    let mut e = Engine::default();
    let short = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 480]] };
    crate::io::add_source(e.session_mut(), "long", short, None, soundcraft_model::FileFormat::Wav);
    crate::io::save_session(&mut e, &path).unwrap();
    let missing = dir.join("Song/Audio Files/long.wav");
    std::fs::remove_file(&missing).unwrap();

    let _limit = crate::io::ImportLimit::set(10_000);
    let elsewhere = crate::io::LargeImport::for_session(&Engine::default(), Some(&dir.join("unsaved"))).unwrap();
    for large in [None, Some(elsewhere)] {
        let mut e = Engine::default();
        assert_eq!(crate::io::open_session(&mut e, &path).unwrap().len(), 1);
        let large = large.or_else(|| crate::io::LargeImport::for_session(&e, None));
        e.offer_import(crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, large.as_ref()).unwrap());
        e.execute("file.import_audio", &json!({"path": flac})).unwrap();
        crate::io::save_session(&mut e, &path).unwrap();
        assert!(!missing.exists());
    }
    drop(_limit);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A copy of the session saved again into the same folder reuses the copy of a take played from
/// disk that it wrote the first time, rather than writing the take again beside it.
#[test]
fn a_repeated_session_copy_reuses_its_copy_of_a_long_import() {
    let dir = fresh_dir("import-copy-twice");
    let flac = tone_flac(&dir, "long.flac");
    let _limit = crate::io::ImportLimit::set(10_000);
    let mut e = Engine::default();
    let large = crate::io::LargeImport::for_session(&e, Some(&dir.join("unsaved"))).unwrap();
    let d = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    e.offer_import(d);
    e.execute("file.import_audio", &json!({"path": flac})).unwrap();
    let st = soundcraft_mix::streamed(e.session().pool.get(e.session().sources[0].id).unwrap()).unwrap();
    let copy = dir.join("Copy");
    let path = copy.join("Song.scraft").to_string_lossy().into_owned();
    assert_eq!(crate::io::save_session_copy(&mut e, &path).unwrap().0, 1);
    let opened = crate::io::streamed_outputs();
    assert_eq!(crate::io::save_session_copy(&mut e, &path).unwrap().0, 0, "the second copy writes no audio");
    assert_eq!(crate::io::streamed_outputs(), opened, "the match is found before any new file is made");
    assert_eq!(files_in(&copy.join("Audio Files")), 1, "one copy of the take");
    assert_eq!(st.whole_reads(), 0);
    // A file of that name that differs anywhere, in its header or far into its audio, is not it.
    let saved = std::fs::read_dir(copy.join("Audio Files")).unwrap().next().unwrap().unwrap().path();
    let bytes = std::fs::read(&saved).unwrap();
    for at in [8, bytes.len() - 3] {
        let mut changed = bytes.clone();
        changed[at] ^= 1;
        std::fs::write(&saved, &changed).unwrap();
        assert_eq!(crate::io::save_session_copy(&mut e, &path).unwrap().0, 1, "a changed file at byte {at} is not reused");
        assert_eq!(files_in(&copy.join("Audio Files")), 2);
        for f in std::fs::read_dir(copy.join("Audio Files")).unwrap() {
            let f = f.unwrap().path();
            if f != saved {
                std::fs::remove_file(f).unwrap();
            }
        }
    }
    std::fs::write(&saved, &bytes).unwrap();
    assert_eq!(crate::io::save_session_copy(&mut e, &path).unwrap().0, 0, "the file put back is reused");
    let mut r = Engine::default();
    assert_eq!(crate::io::open_session(&mut r, &path).unwrap(), Vec::<String>::new());
    drop((st, _limit, e, r));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A copy of the take already in the destination under a later name (its first name free) is
/// found and reused before any new file is made.
#[test]
fn a_copy_of_a_long_import_under_a_later_name_is_reused() {
    let dir = fresh_dir("import-copy-later-name");
    let flac = tone_flac(&dir, "long.flac");
    let _limit = crate::io::ImportLimit::set(10_000);
    let mut e = Engine::default();
    let large = crate::io::LargeImport::for_session(&e, Some(&dir.join("unsaved"))).unwrap();
    let d = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    e.offer_import(d);
    e.execute("file.import_audio", &json!({"path": flac})).unwrap();
    let copy = dir.join("Copy");
    let path = copy.join("Song.scraft").to_string_lossy().into_owned();
    assert_eq!(crate::io::save_session_copy(&mut e, &path).unwrap().0, 1);
    let saved = std::fs::read_dir(copy.join("Audio Files")).unwrap().next().unwrap().unwrap().path();
    let stem = saved.file_stem().unwrap().to_string_lossy().into_owned();
    std::fs::rename(&saved, saved.with_file_name(format!("{stem}_01.wav"))).unwrap();
    let opened = crate::io::streamed_outputs();
    assert_eq!(crate::io::save_session_copy(&mut e, &path).unwrap().0, 0, "the copy under the later name is reused");
    assert_eq!(crate::io::streamed_outputs(), opened, "no new file is made");
    assert_eq!(files_in(&copy.join("Audio Files")), 1);
    let mut r = Engine::default();
    assert_eq!(crate::io::open_session(&mut r, &path).unwrap(), Vec::<String>::new());
    drop((_limit, e, r));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A destination folder that may be entered but not listed (Unix mode 0300) still has its copy
/// of the take found, by name, and reused.
#[cfg(unix)]
#[test]
fn a_copy_of_a_long_import_in_a_folder_that_cannot_be_listed_is_reused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fresh_dir("import-copy-unlisted");
    let flac = tone_flac(&dir, "long.flac");
    let _limit = crate::io::ImportLimit::set(10_000);
    let mut e = Engine::default();
    let large = crate::io::LargeImport::for_session(&e, Some(&dir.join("unsaved"))).unwrap();
    let d = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    e.offer_import(d);
    e.execute("file.import_audio", &json!({"path": flac})).unwrap();
    let copy = dir.join("Copy");
    let path = copy.join("Song.scraft").to_string_lossy().into_owned();
    assert_eq!(crate::io::save_session_copy(&mut e, &path).unwrap().0, 1);
    let media = copy.join("Audio Files");
    std::fs::set_permissions(&media, std::fs::Permissions::from_mode(0o300)).unwrap();
    if std::fs::read_dir(&media).is_ok() {
        // A process allowed past file permissions (root) still lists it: the save would never
        // reach the name-by-name search this test is about. That search is also tested, without
        // permissions, in a_copy_of_a_long_import_after_a_gap_is_reused_when_the_folder_is_unlisted.
        std::fs::set_permissions(&media, std::fs::Permissions::from_mode(0o700)).unwrap();
        eprintln!("skipped: this process may list a folder of mode 0300");
        drop((_limit, e));
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    let opened = crate::io::streamed_outputs();
    let written = crate::io::save_session_copy(&mut e, &path);
    std::fs::set_permissions(&media, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(written.unwrap().0, 0, "the copy is found by name and reused");
    assert_eq!(crate::io::streamed_outputs(), opened, "no new file is made");
    assert_eq!(files_in(&media), 1);
    drop((_limit, e));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Where a folder may not be listed, a copy of the take under a later name, its first name free,
/// is still found by name and reused.
#[test]
fn a_copy_of_a_long_import_after_a_gap_is_reused_when_the_folder_is_unlisted() {
    let dir = fresh_dir("import-copy-unlisted-gap");
    let flac = tone_flac(&dir, "long.flac");
    let _limit = crate::io::ImportLimit::set(10_000);
    let mut e = Engine::default();
    let large = crate::io::LargeImport::for_session(&e, Some(&dir.join("unsaved"))).unwrap();
    let d = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    e.offer_import(d);
    e.execute("file.import_audio", &json!({"path": flac})).unwrap();
    let copy = dir.join("Copy");
    let path = copy.join("Song.scraft").to_string_lossy().into_owned();
    assert_eq!(crate::io::save_session_copy(&mut e, &path).unwrap().0, 1);
    let media = copy.join("Audio Files");
    let saved = std::fs::read_dir(&media).unwrap().next().unwrap().unwrap().path();
    let stem = saved.file_stem().unwrap().to_string_lossy().into_owned();
    std::fs::rename(&saved, saved.with_file_name(format!("{stem}_01.wav"))).unwrap();
    let opened = crate::io::streamed_outputs();
    let unlisted = crate::io::Unlisted::set();
    let written = crate::io::save_session_copy(&mut e, &path);
    drop(unlisted);
    assert_eq!(written.unwrap().0, 0, "the copy past the free first name is reused");
    assert_eq!(crate::io::streamed_outputs(), opened, "no new file is made");
    assert_eq!(files_in(&media), 1);
    drop((_limit, e));
    let _ = std::fs::remove_dir_all(&dir);
}

/// On a volume that matches names whatever their case (the default on Windows and macOS), a copy
/// of the take whose name differs only in case is the file its own name finds, and is reused
/// rather than passed over as a name in use, the session recording it as it is spelt on disk so
/// the folder still opens where case matters. Where the folder may not be listed and that spelling
/// cannot be confirmed, the take is written again instead. (Skipped where names match only in
/// their own case.)
#[test]
fn a_copy_of_a_long_import_named_in_another_case_is_reused() {
    let dir = fresh_dir("import-copy-case");
    let flac = tone_flac(&dir, "long.flac");
    let _limit = crate::io::ImportLimit::set(10_000);
    let mut e = Engine::default();
    let large = crate::io::LargeImport::for_session(&e, Some(&dir.join("unsaved"))).unwrap();
    let d = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    e.offer_import(d);
    e.execute("file.import_audio", &json!({"path": flac})).unwrap();
    let copy = dir.join("Copy");
    let path = copy.join("Song.scraft").to_string_lossy().into_owned();
    assert_eq!(crate::io::save_session_copy(&mut e, &path).unwrap().0, 1);
    let media = copy.join("Audio Files");
    let saved = std::fs::read_dir(&media).unwrap().next().unwrap().unwrap().path();
    let stem = saved.file_stem().unwrap().to_string_lossy().into_owned();
    let upper = format!("{}.WAV", stem.to_uppercase());
    std::fs::rename(&saved, saved.with_file_name(&upper)).unwrap();
    if !saved.exists() {
        eprintln!("skipped: this volume matches names only in their own case");
        drop((_limit, e));
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    let opened = crate::io::streamed_outputs();
    assert_eq!(crate::io::save_session_copy(&mut e, &path).unwrap().0, 0, "the copy named in another case is reused");
    assert_eq!(crate::io::streamed_outputs(), opened, "no new file is made");
    assert_eq!(files_in(&media), 1);
    let mut r = Engine::default();
    assert_eq!(crate::io::open_session(&mut r, &path).unwrap(), Vec::<String>::new());
    assert_eq!(r.session().sources[0].path, format!("Audio Files/{upper}"), "recorded as spelt on disk");

    let unlisted = crate::io::Unlisted::set();
    let written = crate::io::save_session_copy(&mut e, &path);
    drop(unlisted);
    assert_eq!(written.unwrap().0, 1, "a spelling that cannot be confirmed is not reused");
    let mut r = Engine::default();
    assert_eq!(crate::io::open_session(&mut r, &path).unwrap(), Vec::<String>::new());
    let recorded = r.session().sources[0].path.clone();
    let file = recorded.strip_prefix("Audio Files/").unwrap();
    assert!(std::fs::read_dir(&media).unwrap().any(|f| f.unwrap().file_name() == file), "{recorded} is spelt as on disk");
    drop((_limit, e, r));
    let _ = std::fs::remove_dir_all(&dir);
}

/// On a volume that ignores Unicode normalization (as macOS volumes do), a copy of the take whose
/// name is spelt decomposed on disk is the file the composed name finds, though the listing gives
/// only the decomposed spelling, which matches no name of the take as a string. It is reused, by
/// file identity, rather than passed over as a name in use. Here the composed name is a hard link
/// to the decomposed file left out of the listing, which is what such a volume shows; where the
/// volume itself ignores normalization the link is that same file already.
#[test]
fn a_copy_of_a_long_import_spelt_decomposed_on_disk_is_reused() {
    let dir = fresh_dir("import-copy-nfd");
    let flac = tone_flac(&dir, "Caf\u{e9}.flac");
    let _limit = crate::io::ImportLimit::set(10_000);
    let mut e = Engine::default();
    let large = crate::io::LargeImport::for_session(&e, Some(&dir.join("unsaved"))).unwrap();
    let d = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    e.offer_import(d);
    e.execute("file.import_audio", &json!({"path": flac})).unwrap();
    let copy = dir.join("Copy");
    let path = copy.join("Song.scraft").to_string_lossy().into_owned();
    assert_eq!(crate::io::save_session_copy(&mut e, &path).unwrap().0, 1);
    let media = copy.join("Audio Files");
    let saved = std::fs::read_dir(&media).unwrap().next().unwrap().unwrap().file_name().into_string().unwrap();
    assert!(saved.contains('\u{e9}'), "the take keeps its composed name: {saved}");
    let decomposed = saved.replace('\u{e9}', "e\u{301}");
    std::fs::rename(media.join(&saved), media.join(&decomposed)).unwrap();
    match std::fs::hard_link(media.join(&decomposed), media.join(&saved)) {
        Ok(()) => {}
        // The volume finds the composed name under the decomposed spelling already.
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => {
            eprintln!("skipped: this volume can't make the hard link: {err}");
            drop((_limit, e));
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
    }
    let files = files_in(&media);
    let opened = crate::io::streamed_outputs();
    let hidden = crate::io::ListedWithout::set(&saved);
    let written = crate::io::save_session_copy(&mut e, &path);
    drop(hidden);
    assert_eq!(written.unwrap().0, 0, "the copy spelt decomposed is reused");
    assert_eq!(crate::io::streamed_outputs(), opened, "no new file is made");
    assert_eq!(files_in(&media), files);
    let mut r = Engine::default();
    assert_eq!(crate::io::open_session(&mut r, &path).unwrap(), Vec::<String>::new());
    assert_eq!(r.session().sources[0].path, format!("Audio Files/{decomposed}"), "recorded as spelt on disk");
    drop((_limit, e, r));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A take whose name lowercases differently alone than inside a file name (a capital sigma ends
/// a word on its own but not before ".wav") is still found again by a repeated save.
#[test]
fn a_copy_of_a_long_import_named_with_a_sigma_is_reused() {
    let dir = fresh_dir("import-copy-sigma");
    let flac = tone_flac(&dir, "\u{39f}\u{3a3}.flac");
    let _limit = crate::io::ImportLimit::set(10_000);
    let mut e = Engine::default();
    let large = crate::io::LargeImport::for_session(&e, Some(&dir.join("unsaved"))).unwrap();
    let d = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    e.offer_import(d);
    e.execute("file.import_audio", &json!({"path": flac})).unwrap();
    let copy = dir.join("Copy");
    let path = copy.join("Song.scraft").to_string_lossy().into_owned();
    assert_eq!(crate::io::save_session_copy(&mut e, &path).unwrap().0, 1);
    let media = copy.join("Audio Files");
    let saved = std::fs::read_dir(&media).unwrap().next().unwrap().unwrap().file_name();
    assert!(saved.to_string_lossy().contains('\u{3a3}'), "the take keeps its name: {saved:?}");
    let opened = crate::io::streamed_outputs();
    assert_eq!(crate::io::save_session_copy(&mut e, &path).unwrap().0, 0, "the identical copy is reused");
    assert_eq!(crate::io::streamed_outputs(), opened, "no new file is made");
    assert_eq!(files_in(&media), 1);
    drop((_limit, e));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A link left in the destination that names the file a save is about to write is never taken
/// for a copy of the take, and its name is passed over. (Skipped where links cannot be made.)
#[test]
fn a_link_to_the_new_copy_is_never_reused_for_a_long_import() {
    copy_beside_a_dangling_link("import-copy-link", false);
}

/// The same with the automation roots in force: a link whose target is missing is passed over
/// before the write roots are asked about it, so it never fails the save.
#[test]
fn a_dangling_link_is_passed_over_under_the_automation_roots() {
    copy_beside_a_dangling_link("import-copy-link-roots", true);
}

fn copy_beside_a_dangling_link(tag: &str, confined: bool) {
    let dir = fresh_dir(tag);
    let flac = tone_flac(&dir, "long.flac");
    let _limit = crate::io::ImportLimit::set(10_000);
    let mut e = Engine::default();
    let large = crate::io::LargeImport::for_session(&e, Some(&dir.join("unsaved"))).unwrap();
    let d = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    e.offer_import(d);
    e.execute("file.import_audio", &json!({"path": flac})).unwrap();
    // The name the take is saved under, from a first copy elsewhere.
    let first = dir.join("First").join("Song.scraft");
    crate::io::save_session_copy(&mut e, &first.to_string_lossy()).unwrap();
    let saved = std::fs::read_dir(dir.join("First").join("Audio Files")).unwrap().next().unwrap().unwrap().path();
    let stem = saved.file_stem().unwrap().to_string_lossy().into_owned();
    let media = dir.join("Copy").join("Audio Files");
    std::fs::create_dir_all(&media).unwrap();
    let link = media.join(format!("{stem}.wav"));
    let target = media.join(format!("{stem}_01.wav"));
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&target, &link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&target, &link);
    #[cfg(not(any(unix, windows)))]
    let made: std::io::Result<()> = Err(std::io::ErrorKind::Unsupported.into());
    if made.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    let path = dir.join("Copy").join("Song.scraft").to_string_lossy().into_owned();
    let roots = if confined { crate::file_access::AutomationRoots::new(&[&dir], &[&dir]).unwrap() } else { None };
    let written = crate::file_access::confine(roots.as_ref(), || crate::io::save_session_copy(&mut e, &path));
    assert_eq!(written.unwrap().0, 1, "the take is written");
    assert!(target.is_file(), "the take is written under the next free name");
    let mut r = Engine::default();
    assert_eq!(crate::io::open_session(&mut r, &path).unwrap(), Vec::<String>::new(), "the copy opens with its take");
    drop((_limit, e, r));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A cancelled conversion stops, fails as cancelled and leaves no part file behind.
#[test]
fn a_cancelled_conversion_leaves_nothing_behind() {
    let dir = fresh_dir("import-cancel");
    let large = large_in(&dir);
    let _limit = crate::io::ImportLimit::set(10_000);
    large.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    for flac in [tone_flac(&dir, "long.flac"), unknown_length_flac(&dir, "stream.flac")] {
        let err = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap_err().to_string();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(files_in(&large.dir), 0);
    }
    drop(_limit);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A pipe named for import is refused without waiting for a writer, as before the conversion
/// probe opened files (Linux: the coreutils tool makes it).
#[cfg(target_os = "linux")]
#[test]
fn importing_a_pipe_is_refused_without_waiting() {
    let dir = fresh_dir("import-pipe");
    let pipe = dir.join("pipe.flac");
    if !std::process::Command::new("mkfifo").arg(&pipe).status().is_ok_and(|s| s.success()) {
        return;
    }
    let err = crate::io::decode_import_into(&pipe.to_string_lossy(), 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large_in(&dir)))
        .unwrap_err()
        .to_string();
    assert!(err.contains("not a regular file"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// An import longer, at the session rate, than an in-memory rate conversion gives is never cut
/// short: it is converted to a file at its full length, or refused when there is nowhere to put
/// one, though its sample count is within the import limit.
#[test]
fn an_import_longer_than_an_in_memory_conversion_is_never_cut_short() {
    let dir = fresh_dir("import-cap");
    let flac = tone_flac(&dir, "long.flac");
    let whole = crate::io::decode_import(&flac, 48_000, crate::SrcQuality::Better, u64::MAX).unwrap();
    let large = large_in(&dir);
    let _cap = crate::io::ImportLimit::set(usize::MAX).with_resample_cap(whole.frames() / 2);
    let err = crate::io::decode_import(&flac, 48_000, crate::SrcQuality::Better, u64::MAX).unwrap_err().to_string();
    assert!(err.contains("too large"), "{err}");
    let d = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    assert_eq!(d.frames(), whole.frames(), "the whole file, not the first part");
    assert!(soundcraft_mix::streamed(&d.audio).is_some());
    // At its own rate nothing is converted, so it still fits in memory.
    let same = crate::io::decode_import_into(&flac, 44_100, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    assert!(soundcraft_mix::streamed(&same.audio).is_none());
    assert_eq!(same.frames(), 88_200);
    drop(_cap);
    drop((d, same));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Opening or starting another session changes the session serial an import is tied to; saving
/// the same session does not.
#[test]
fn the_session_serial_changes_with_the_session_not_with_a_save() {
    let dir = fresh_dir("session-serial");
    let mut e = Engine::default();
    let first = e.session_serial();
    assert_ne!(Engine::default().session_serial(), first, "two engines share a serial");
    crate::io::save_session(&mut e, &dir.join("A.scraft").to_string_lossy()).unwrap();
    assert_eq!(e.session_serial(), first, "saving changed it");
    e.replace_session(soundcraft_model::Session::default());
    assert_ne!(e.session_serial(), first, "another session kept it");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file whose audio fits in memory at the session rate but not at its own (a high-rate file
/// imported into a lower-rate session) is decoded a block at a time from the start: the decoder
/// could not hold it, so the compressed file is never read into memory whole first.
#[test]
fn a_file_too_long_at_its_own_rate_is_never_read_whole() {
    let dir = fresh_dir("import-high-rate");
    let flac = tone_flac(&dir, "high.flac");
    let large = large_in(&dir);
    // 88,200 stereo frames: 176,400 samples at 44.1 kHz, 88,200 at 22.05 kHz.
    let _limit = crate::io::ImportLimit::set(100_000);
    let before = crate::io::WHOLE_READS.with(std::cell::Cell::get);
    let d = crate::io::decode_import_into(&flac, 22_050, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    assert_eq!(crate::io::WHOLE_READS.with(std::cell::Cell::get), before, "the file was read whole before decoding");
    assert_eq!(d.frames(), 44_100);
    assert!(soundcraft_mix::streamed(&d.audio).is_some());
    drop(_limit);
    drop(d);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_saved_template_opens_as_a_new_untitled_session_with_its_tracks_and_no_clips() {
    let dir = template_dir("new");
    let file = dir.join("Band.scraft");
    let mut e = crate::demo::demo_engine();
    let rate = e.session().sample_rate.hz();
    let clip = e.session().track_by_name("Kick").unwrap().clips()[0].id;
    e.execute("clip.effects_set", &json!({"clip": clip.0, "params": {"gain": -6.0}})).unwrap();
    e.execute("edit.room_tone_set", &json!({"clip": clip.0})).unwrap();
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
    assert!(s.room_tone.is_none() && !s.edit.values.keys().any(|key| key.starts_with("room_tone.fx.")));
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

/// A song started from a template sounds like the one it was made from: same routing, sends, plugins with
/// their settings, instruments, automation, groups and markers.
#[test]
fn a_song_from_a_template_has_its_routing_and_plugin_settings() {
    let dir = template_dir("routing");
    let file = dir.join("Band.scraft");
    let mut e = crate::demo::demo_engine();
    let kick = e.session().track_by_name("Kick").unwrap().id;
    let before = e.session().track(kick).unwrap().mixer.clone();
    {
        let s = e.session_mut();
        let drums = s.add_bus("Drums", ChannelFormat::Stereo);
        let mixer = &mut s.track_mut(kick).unwrap().mixer;
        mixer.output = Route::Bus(drums);
        for value in mixer.inserts[0].as_mut().unwrap().params.values_mut() {
            *value += 1.0;
        }
    }
    e.execute("edit.select", &json!({"tracks": ["Kick", "Snare"]})).unwrap();
    e.execute("track.group", &json!({"name": "Drums"})).unwrap();
    assert_ne!(e.session().track(kick).unwrap().mixer, before, "the test changed the kick's routing and plugin");
    e.execute("session.save_template", &json!({"path": file.to_string_lossy()})).unwrap();
    let mut opened = Engine::default();
    opened.execute("session.new", &json!({"template": file.to_string_lossy()})).unwrap();

    let (from, to) = (e.session(), opened.session());
    for (a, b) in from.tracks.iter().zip(&to.tracks) {
        assert_eq!(a.mixer, b.mixer, "{}: routing, sends, plugins and levels", a.name);
        assert_eq!(a.instrument, b.instrument, "{}: instrument", a.name);
        assert_eq!(a.automation, b.automation, "{}: automation", a.name);
    }
    assert_eq!(from.busses, to.busses);
    assert!(!to.groups.is_empty() && from.groups == to.groups, "track groups");
    assert_eq!(from.markers, to.markers);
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

/// A session of some of the tracks brings all the audio those tracks can play, and no more.
#[test]
fn selected_tracks_as_new_session_leaves_out_the_audio_of_other_tracks() {
    let mut e = crate::demo::demo_engine();
    let id = |e: &Engine, name: &str| e.session().track_by_name(name).unwrap().id;
    let (kick, keys) = (id(&e, "Kick"), id(&e, "Keys"));
    let kick_file = e.session().track(kick).unwrap().clips()[0].source().unwrap();
    // Kick's clips are only on the playlist that isn't shown, and Keys plays another file.
    let sample = e.session().sources.iter().map(|s| s.id).find(|s| *s != kick_file).unwrap();
    e.execute("track.playlist_new", &json!({"track": kick.0})).unwrap();
    assert!(e.session().track(kick).unwrap().clips().is_empty());
    e.session_mut().track_mut(keys).unwrap().instrument.as_mut().unwrap().sample = Some(sample);
    e.session_mut().room_tone = Some(soundcraft_model::RoomTone { source: sample, offset: 0, length: 100, gain_db: 0.0 });
    let params = [("room_tone.fx.params.gain", -6.0), ("room_tone.fx.bypass", 1.0), ("room_tone.fx.bypassed_gain_db", -12.0)];
    for (key, value) in params {
        e.session_mut().edit.values.insert(key.into(), value);
    }
    let all = e.session().sources.len();
    for (tracks, used, tone) in [(vec![kick], vec![kick_file], false), (vec![kick, keys], vec![kick_file, sample], true)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Part.scraft");
        e.execute("file.export_selected_tracks_as_session", &json!({"path": path, "tracks": tracks.iter().map(|t| t.0).collect::<Vec<_>>()}))
            .unwrap();
        let mut part = Engine::default();
        assert!(crate::io::open_session(&mut part, &path).unwrap().is_empty(), "no audio is missing");
        let mut ids: Vec<_> = part.session().sources.iter().map(|s| s.id).collect();
        ids.sort();
        let mut used = used;
        used.sort();
        assert_eq!(ids, used);
        assert_eq!(files_in(&dir.path().join("Audio Files")), used.len());
        assert_eq!(part.session().room_tone.is_some(), tone, "the room tone goes with its file");
        for (key, value) in params {
            assert_eq!(part.session().edit.values.get(key).copied(), tone.then_some(value), "{key}");
        }
    }
    assert_eq!(e.session().sources.len(), all, "the open session keeps every file");
}

/// Its clips can still be put back as they were: a warped one unwarped, a quantized one restored.
#[test]
fn selected_tracks_as_new_session_keeps_what_their_clips_go_back_to() {
    let mut e = crate::demo::demo_engine();
    let id = |e: &Engine, name: &str| e.session().track_by_name(name).unwrap().id;
    let (pad, keys, bass) = (id(&e, "Pad"), id(&e, "Keys"), id(&e, "Bass"));
    let first = |e: &Engine, t| e.session().track(t).unwrap().clips()[0].clone();
    let before = first(&e, pad);
    e.execute("track.elastic", &json!({"track": pad.0, "algorithm": "polyphonic"})).unwrap();
    e.execute("clip.elastic_properties", &json!({"clips": [before.id.0], "ratio": 1.5})).unwrap();
    let notes = first(&e, keys).id;
    let soundcraft_model::ClipContent::Midi { sequence } = first(&e, keys).content else { panic!() };
    for clip in [notes, first(&e, bass).id] {
        e.session_mut().midi_originals.insert(clip.0, sequence.clone());
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Part.scraft");
    e.execute("file.export_selected_tracks_as_session", &json!({"path": path, "tracks": [pad.0, keys.0]})).unwrap();
    let mut part = Engine::default();
    crate::io::open_session(&mut part, &path).unwrap();
    assert_eq!(part.session().midi_originals.keys().copied().collect::<Vec<_>>(), [notes.0]);
    part.execute("clip.remove_warp", &json!({"clips": [before.id.0]})).unwrap();
    let back = first(&part, pad);
    assert_eq!((back.source(), back.length), (before.source(), before.length));
}

/// Issue #550: a damaged FLAC still imports at its full length (craft-audio fills the lost frames
/// with silence), and the result says so instead of passing the silence off as audio: read by the
/// command, decoded by the app's worker thread first, or linked.
#[test]
fn import_of_a_damaged_flac_keeps_its_length_and_warns() {
    let dir = std::env::temp_dir().join(format!("sc-import-damaged-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("take.flac").to_string_lossy().into_owned();
    let mut buf = AudioBuffer::new(48_000, 1, 48_000);
    for (i, s) in buf.channels[0].iter_mut().enumerate() {
        *s = (i as f32 * 0.05).sin() * 0.25;
    }
    let intact = craft_audio::encode(&buf, &EncodeOptions::new(craft_audio::EncodeFormat::Flac)).unwrap();
    let mut damaged = intact.clone();
    damaged[intact.len() / 2] ^= 0xFF;

    for (bytes, warns) in [(&intact, false), (&damaged, true)] {
        std::fs::write(&path, bytes).unwrap();
        let mut e = Engine::default();
        let read = e.execute("file.import_audio", &json!({"path": path})).unwrap();
        e.offer_import(crate::io::decode_import(&path, e.session().sample_rate.hz(), crate::SrcQuality::Better, u64::MAX).unwrap());
        let offered = e.execute("file.import_audio", &json!({"path": path})).unwrap();
        let mut results = vec![("read", read), ("offered", offered)];
        if cfg!(any(unix, windows)) {
            results.push(("linked", e.execute("file.import_audio", &json!({"path": path, "link": true})).unwrap()));
        }
        for (how, r) in results {
            let file = &r["imported"][0];
            assert_eq!(file["frames"], 48_000, "{how}: {r}");
            let warning = file["warning"].as_str();
            assert_eq!(warning.is_some(), warns, "{how}: {r}");
            assert!(warning.is_none_or(|w| w.contains("take.flac") && w.contains("damaged")), "{how}: {r}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `tone_flac` (or `unknown_length_flac`) with a byte in the middle of its audio flipped: the
/// frame it hits is lost, and craft-audio fills it with silence.
fn damage(path: &str) {
    let mut bytes = std::fs::read(path).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xFF;
    std::fs::write(path, bytes).unwrap();
}

/// Whether the one file a `file.import_audio` result lists warns that it is damaged.
fn warns_damaged(r: &Value, name: &str) -> bool {
    r["imported"][0]["warning"].as_str().is_some_and(|w| w.contains(name) && w.contains("damaged"))
}

/// Issue #550: a damaged file decoded a block at a time still warns, whether it is held in memory
/// (it does not say how long it is) or converted to a file played from disk (too long to hold, or
/// the session has no room left for it).
#[test]
fn a_damaged_file_decoded_a_block_at_a_time_warns() {
    let dir = fresh_dir("import-damaged-streamed");
    let large = large_in(&dir);
    let held = unknown_length_flac(&dir, "stream.flac");
    let long = tone_flac(&dir, "long.flac");
    let no_room = tone_flac(&dir, "no-room.flac");
    for path in [&held, &long, &no_room] {
        let rate = 48_000;
        let intact = crate::io::decode_import(path, rate, crate::SrcQuality::Better, u64::MAX).unwrap().frames();
        damage(path);
        let _limit = (path == &long).then(|| crate::io::ImportLimit::set(10_000));
        let room = if path == &no_room { 1_000 } else { u64::MAX };
        let d = crate::io::decode_import_into(path, rate, crate::SrcQuality::Better, room, Some(&large)).unwrap();
        assert_eq!(soundcraft_mix::streamed(&d.audio).is_some(), path != &held, "{path}");
        assert_eq!(d.frames(), intact, "{path}: the lost audio is silence, not missing");
        let mut e = Engine::default();
        e.offer_import(d);
        let r = e.execute("file.import_audio", &json!({"path": path})).unwrap();
        let name = std::path::Path::new(path).file_name().unwrap().to_string_lossy();
        assert!(warns_damaged(&r, &name), "{path}: {r}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Issue #550: copied into a Media Folder, and imported from bytes (the browser), a damaged file
/// warns as well.
#[test]
fn a_damaged_file_warns_copied_into_a_media_folder_and_imported_from_bytes() {
    let dir = fresh_dir("import-damaged-media-folder");
    let flac = tone_flac(&dir, "take.flac");
    damage(&flac);
    #[cfg(any(unix, windows))]
    {
        let media = dir.join("Media");
        std::fs::create_dir(&media).unwrap();
        let mut e = Engine { catalog_index: Some(dir.join("index.sqlite")), ..Engine::default() };
        e.execute("media.configure", &json!({"enabled": true, "folders": [media]})).unwrap();
        let r = e.execute("file.import_audio", &json!({"path": flac, "media_folder": media})).unwrap();
        assert!(warns_damaged(&r, "take.flac"), "copied: {r}");
        // Decoded by the app's worker thread first, then placed.
        let d = crate::io::decode_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, &e.media_catalog, &media).unwrap();
        e.offer_import(d);
        let r = e.execute("file.import_audio", &json!({"path": flac, "media_folder": media})).unwrap();
        assert!(warns_damaged(&r, "take.flac"), "copied by the worker: {r}");
    }
    let mut e = Engine::default();
    let bytes = std::fs::read(&flac).unwrap();
    let r = crate::io::import_audio_bytes(&mut e, "take.flac", &bytes, None, None, 0).unwrap();
    assert!(r["warning"].as_str().is_some_and(|w| w.contains("take.flac") && w.contains("damaged")), "from bytes: {r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Copying a file too long for memory into a Media Folder is refused with a message that offers
/// the session import instead, and leaves nothing in the folder.
#[test]
fn a_file_too_long_to_hold_in_memory_is_refused_up_front_for_a_media_folder_copy() {
    let dir = fresh_dir("import-long-media-folder");
    let flac = tone_flac(&dir, "long.flac");
    let media = dir.join("Media");
    std::fs::create_dir(&media).unwrap();
    let mut e = Engine { catalog_index: Some(dir.join("index.sqlite")), ..Engine::default() };
    e.execute("media.configure", &json!({"enabled": true, "folders": [media]})).unwrap();
    let _limit = crate::io::ImportLimit::set(10_000);
    let err = e.execute("file.import_audio", &json!({"path": flac, "media_folder": media})).unwrap_err().to_string();
    assert!(err.contains("too long to copy into a Media Folder") && err.contains("into the session"), "{err}");
    assert_eq!(files_in(&media), 0);
    drop(_limit);
    // A session with no room left refuses a short file for that, not for its length, whether or not
    // the file says how long it is.
    for short in [flac, unknown_length_flac(&dir, "stream.flac")] {
        let err = crate::io::decode_into(&short, 48_000, crate::SrcQuality::Better, 0, &e.media_catalog, &media).unwrap_err().to_string();
        assert!(err.contains("already in the session") && !err.contains("too long"), "{err}");
    }
    assert_eq!(files_in(&media), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Replacing the open session's own file with some of its tracks leaves the open session unsaved.
#[test]
fn an_export_over_the_open_session_leaves_it_with_unsaved_changes() {
    let mut e = crate::demo::demo_engine();
    let kick = e.session().track_by_name("Kick").unwrap().id;
    let dir = tempfile::tempdir().unwrap();
    let own = dir.path().join("Song.scraft");
    e.execute("session.save_as", &json!({"path": own})).unwrap();
    let export = |e: &mut Engine, params: serde_json::Value| e.execute("file.export_selected_tracks_as_session", &params);
    let err = export(&mut e, json!({"path": own, "tracks": [kick.0]})).unwrap_err().to_string();
    assert!(err.contains("already exists"), "{err}");
    export(&mut e, json!({"path": dir.path().join("Part.scraft"), "tracks": [kick.0]})).unwrap();
    assert!(!e.is_dirty(), "a file of its own changes nothing here");
    export(&mut e, json!({"path": own, "tracks": [kick.0], "replace": true})).unwrap();
    assert!(e.is_dirty(), "its file lacks the other tracks now");
    e.execute("session.save", &json!({})).unwrap();
    let mut back = Engine::default();
    assert!(crate::io::open_session(&mut back, &own).unwrap().is_empty());
    assert_eq!(back.session().tracks.len(), e.session().tracks.len());
}

/// So does a template saved over it, which holds no clips or audio at all.
#[test]
fn a_template_over_the_open_session_leaves_it_with_unsaved_changes() {
    let mut e = crate::demo::demo_engine();
    let dir = tempfile::tempdir().unwrap();
    let own = dir.path().join("Song.scraft");
    e.execute("session.save_as", &json!({"path": own})).unwrap();
    e.execute("session.save_template", &json!({"path": dir.path().join("Start.scraft")})).unwrap();
    assert!(!e.is_dirty(), "a file of its own changes nothing here");
    e.execute("session.save_template", &json!({"path": own, "replace": true})).unwrap();
    assert!(e.is_dirty(), "its file has no clips now");
    e.execute("session.save", &json!({})).unwrap();
    assert!(!e.is_dirty(), "a save writes the whole session again");
    let mut back = Engine::default();
    assert!(crate::io::open_session(&mut back, &own).unwrap().is_empty());
    assert_eq!(back.session().all_clips().count(), e.session().all_clips().count());
}

/// Every other export, and a track preset, that is given the open session's own file does the same.
#[test]
fn a_midi_text_score_clip_or_preset_file_over_the_open_session_leaves_it_with_unsaved_changes() {
    let mut e = crate::demo::demo_engine();
    let clip = e.session().track_by_name("Kick").unwrap().clips()[0].id;
    e.execute("edit.select", &json!({"tracks": ["Kick"], "clips": [clip.0]})).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let own = dir.path().join("Song.scraft");
    e.execute("session.save_as", &json!({"path": own})).unwrap();
    for id in [
        "file.export_midi",
        "file.export_session_text",
        "file.export_sibelius",
        "file.send_to_sibelius",
        "file.print_score",
        "file.export_clip_groups",
        "track.save_preset",
    ] {
        e.execute(id, &json!({"path": dir.path().join(format!("{id}.out"))})).unwrap();
        assert!(!e.is_dirty(), "{id}: a file of its own changes nothing here");
        e.execute(id, &json!({"path": own, "replace": true})).unwrap();
        assert!(e.is_dirty(), "{id}: its file is not the session now");
        e.execute("session.save", &json!({})).unwrap();
        assert!(!e.is_dirty(), "{id}: a save writes the whole session again");
        let mut back = Engine::default();
        assert!(crate::io::open_session(&mut back, &own).unwrap().is_empty(), "{id}");
    }
}

#[test]
fn selected_tracks_as_new_session_drops_the_markers_of_tracks_it_leaves_out() {
    let mut e = crate::demo::demo_engine();
    let ids: Vec<_> = e.session().tracks.iter().map(|t| t.id).take(2).collect();
    let (kept, left) = (ids[0], ids[1]);
    e.execute("markers.add", &json!({"name": "Kept", "at": 1000, "track": kept.0})).unwrap();
    e.execute("markers.add", &json!({"name": "Left", "at": 2000, "track": left.0})).unwrap();
    e.execute("markers.add", &json!({"name": "Song", "at": 3000})).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Part.scraft");
    e.execute("file.export_selected_tracks_as_session", &json!({"path": path.to_string_lossy(), "tracks": [kept.0]})).unwrap();
    for name in ["Kept", "Left", "Song"] {
        assert!(e.session().markers.iter().any(|m| m.name == name), "the open session keeps every marker: {name}");
    }

    let mut part = Engine::default();
    part.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
    let markers = &part.session().markers;
    assert!(markers.iter().all(|m| m.name != "Left"), "a left-out track's marker is dropped");
    assert!(markers.iter().any(|m| m.name == "Kept" && m.track == Some(kept)), "a kept track's marker stays on it");
    assert!(markers.iter().any(|m| m.name == "Song" && m.track.is_none()), "ruler markers stay");
}

/// A WAV of a second of stereo at 48 kHz, its samples, and the stream threshold lowered so it
/// counts as long until the guard is dropped.
fn long_wav(dir: &std::path::Path) -> (String, AudioBuffer, crate::io::StreamThreshold) {
    let left: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.03).sin() * 0.3).collect();
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![left.iter().map(|v| -v * 0.5).collect(), left] };
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
    let path = dir.join("long.wav");
    std::fs::write(&path, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
    (path.to_string_lossy().into_owned(), buf, crate::io::StreamThreshold::set(10_000))
}

/// The stream the session's only source plays from.
fn only_stream(e: &Engine) -> std::sync::Arc<soundcraft_mix::StreamedAudio> {
    soundcraft_mix::streamed(e.session().pool.get(e.session().sources[0].id).unwrap()).expect("played from disk")
}

/// Roadmap 6.3: a long file imported into a saved session is copied into it at once and plays from
/// that copy, never held whole in memory, so the original can go away before the next save.
#[test]
fn a_long_import_into_a_saved_session_plays_from_its_copy_at_once() {
    let dir = fresh_dir("import-stream-saved");
    let (wav, buf, _threshold) = long_wav(&dir);
    let session = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    let mut e = Engine::default();
    crate::io::save_session(&mut e, &session).unwrap();
    let read_whole = crate::io::WHOLE_READS.get();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    assert_eq!(crate::io::WHOLE_READS.get(), read_whole, "the file was read whole");
    let audio_dir = dir.join("Song").join("Audio Files");
    assert!(only_stream(&e).path().starts_with(&audio_dir));
    std::fs::remove_file(&wav).unwrap();
    crate::io::save_session(&mut e, &session).unwrap();
    assert_eq!(files_in(&audio_dir), 1, "the save writes no second copy");
    let mut back = Engine::default();
    assert!(crate::io::open_session(&mut back, &session).unwrap().is_empty());
    assert!(same_samples(&only_stream(&back).decode_whole().unwrap(), &buf));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A session never saved has no folder to copy into: it plays the original, and the first save
/// (after an autosave of its own) copies it. The original is only read.
#[test]
fn a_long_import_into_a_session_never_saved_is_copied_by_the_first_save() {
    let dir = fresh_dir("import-stream-unsaved");
    let (wav, buf, _threshold) = long_wav(&dir);
    let original = std::fs::read(&wav).unwrap();
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    let st = only_stream(&e);
    assert_eq!(st.path(), std::path::Path::new(&wav));
    let clip = e.session().tracks[0].clips()[0].id;
    e.execute("edit.select", &json!({"clips": [clip.0]})).unwrap();
    e.execute("edit.copy", &json!({})).unwrap();

    let autosaver = crate::autosave::Autosaver::new(dir.join("Autosave"));
    autosaver.write(e.session_arc(), None, None);
    autosaver.flush().unwrap();
    let session = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    crate::io::save_session(&mut e, &session).unwrap();
    assert_eq!(st.whole_reads(), 0, "saving held the whole file in memory");
    assert!(only_stream(&e).path().starts_with(dir.join("Song").join("Audio Files")), "the session plays its own copy once saved");
    e.execute("edit.paste", &json!({})).unwrap();
    assert_eq!(e.session().sources.len(), 1, "a paste of the import finds the copy the save made");
    assert_eq!(std::fs::read(&wav).unwrap(), original);
    std::fs::remove_file(&wav).unwrap();
    drop(autosaver);
    let left = crate::autosave::leftovers(&dir.join("Autosave"));
    let mut recovered = Engine::default();
    assert!(crate::autosave::recover(&mut recovered, &left[0]).unwrap().is_empty());
    for e in [&e, &recovered] {
        assert!(same_samples(&only_stream(e).decode_whole().unwrap(), &buf));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file too long for memory is copied at once also into a session never saved: the original can go away
/// before the first save.
#[test]
fn an_import_too_long_for_memory_into_a_session_never_saved_does_not_need_its_original() {
    let dir = fresh_dir("import-stream-unsaved-too-long");
    let (wav, buf, _threshold) = long_wav(&dir);
    let mut e = Engine::default();
    let large = crate::io::LargeImport::for_session(&e, Some(&dir.join("unsaved"))).unwrap();
    assert!(
        !crate::io::decode_import(&wav, 48_000, crate::SrcQuality::Better, u64::MAX).unwrap().lacks_copy(false),
        "one that fits in memory plays the original"
    );
    let _limit = crate::io::ImportLimit::set(10_000);
    assert!(
        crate::io::decode_import(&wav, 48_000, crate::SrcQuality::Better, u64::MAX).unwrap().lacks_copy(false),
        "read without the folder, as while it hovers"
    );
    e.offer_import(crate::io::decode_import_into(&wav, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap());
    assert!(e.execute("file.import_audio", &json!({"path": wav})).unwrap()["warning"].is_null());
    assert!(only_stream(&e).path().starts_with(dir.join("unsaved")), "plays {}", only_stream(&e).path().display());
    std::fs::remove_file(&wav).unwrap();
    let session = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    assert!(e.execute("session.save", &json!({"path": session})).unwrap()["warning"].is_null());
    let mut back = Engine::default();
    assert!(crate::io::open_session(&mut back, &session).unwrap().is_empty());
    assert!(same_samples(&only_stream(&back).decode_whole().unwrap(), &buf));
    drop((_limit, _threshold, e, back));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A long import still being read while its session is saved for the first time was started without
/// a folder to copy into: it plays the original, and says so. The next save copies it.
#[test]
fn a_long_import_read_during_the_first_save_says_it_plays_its_original() {
    let dir = fresh_dir("import-stream-during-save");
    let (wav, buf, _threshold) = long_wav(&dir);
    let session = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    let mut e = Engine::default();
    let read = crate::io::decode_import(&wav, 48_000, crate::SrcQuality::Better, u64::MAX).unwrap();
    crate::io::save_session(&mut e, &session).unwrap();
    e.offer_import(read);
    let imported = e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    assert!(imported["warning"].as_str().is_some_and(|w| w.starts_with("long.wav plays from the original file")), "{imported}");
    assert_eq!(only_stream(&e).path(), std::path::Path::new(&wav));
    crate::io::save_session(&mut e, &session).unwrap();
    std::fs::remove_file(&wav).unwrap();
    assert!(same_samples(&only_stream(&e).decode_whole().unwrap(), &buf));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An original that changes or goes away before the first save must neither put other audio in the
/// session nor keep the rest of it from being saved or autosaved.
#[test]
fn an_import_whose_original_goes_away_before_the_first_save_does_not_block_it() {
    let dir = fresh_dir("import-stream-changed");
    let (wav, buf, _threshold) = long_wav(&dir);
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    let short = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 100]] };
    let bytes = craft_audio::encode(&short, &EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
    crate::io::import_audio_bytes(&mut e, "take.wav", &bytes, None, None, 0).unwrap();
    let original = std::fs::read(&wav).unwrap();
    let mut changed = original.clone();
    let end = changed.len() - 1_000;
    changed[end..].fill(0);
    std::fs::write(&wav, changed).unwrap();

    let autosaver = crate::autosave::Autosaver::new(dir.join("Autosave"));
    autosaver.write(e.session_arc(), None, None);
    autosaver.flush().unwrap();
    drop(autosaver);
    let left = crate::autosave::leftovers(&dir.join("Autosave"));
    let mut recovered = Engine::default();
    assert_eq!(crate::autosave::recover(&mut recovered, &left[0]).unwrap().len(), 1, "only the changed file is missing");

    let session = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    let saved = e.execute("session.save", &json!({"path": session})).unwrap();
    assert!(saved["warning"].as_str().is_some_and(|w| w.contains("long.wav")), "{saved}");
    assert!(e.is_dirty(), "work left out of the save is still unsaved");
    let steps = std::iter::from_fn(|| e.undo().then_some(())).count();
    assert!(e.is_dirty(), "the empty session is not what the file holds");
    (0..steps).for_each(|_| assert!(e.redo()));
    assert_eq!(files_in(&dir.join("Song").join("Audio Files")), 1, "only the readable take was copied");
    let mut back = Engine::default();
    assert_eq!(crate::io::open_session(&mut back, &session).unwrap().len(), 1, "the changed file is not played as the import");

    // Back as another file, as on a drive plugged in again: what was open stays unreadable.
    std::fs::remove_file(&wav).unwrap();
    std::fs::write(&wav, original).unwrap();
    assert!(crate::io::open_session(&mut back, &session).unwrap().is_empty());
    assert!(same_samples(&only_stream(&back).decode_whole().unwrap(), &buf));
    assert!(e.execute("session.save", &json!({"path": session})).unwrap()["warning"].is_null(), "the next save copies it");
    assert!(!e.is_dirty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The autosave's copy stands in for an original that is gone for good.
#[test]
fn the_first_save_uses_the_autosaves_copy_of_an_original_that_is_gone() {
    let dir = fresh_dir("import-stream-autosaved");
    let (wav, buf, _threshold) = long_wav(&dir);
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    let autosaver = crate::autosave::Autosaver::new(dir.join("Autosave"));
    autosaver.write(e.session_arc(), None, None);
    autosaver.flush().unwrap();
    std::fs::write(&wav, b"gone").unwrap();
    let session = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    assert!(e.execute("session.save", &json!({"path": session})).unwrap()["warning"].is_null());
    assert!(!e.is_dirty());
    drop(autosaver);
    let mut back = Engine::default();
    assert!(crate::io::open_session(&mut back, &session).unwrap().is_empty());
    for e in [&e, &back] {
        assert!(same_samples(&only_stream(e).decode_whole().unwrap(), &buf));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Once saved, Undo and Redo play the session's copy too: the original may be gone by then.
#[test]
fn undo_after_the_first_save_plays_the_saved_copy() {
    let dir = fresh_dir("import-stream-undo");
    let (wav, buf, _threshold) = long_wav(&dir);
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    e.execute("track.new", &json!({"kind": "audio"})).unwrap();
    let session = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    crate::io::save_session(&mut e, &session).unwrap();
    std::fs::write(&wav, b"gone").unwrap();
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(only_stream(&e).path().starts_with(dir.join("Song").join("Audio Files")));
    assert!(e.execute("session.save", &json!({"path": session})).unwrap()["warning"].is_null());
    assert_eq!(files_in(&dir.join("Song").join("Audio Files")), 1, "the copy is used again");
    assert_eq!(crate::io::STREAMED_COMPARES.get(), 0, "without reading all of it");
    assert!(same_samples(&only_stream(&e).decode_whole().unwrap(), &buf));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An import that Redo brings back still has the autosave's copy: its original may be gone by then.
#[test]
fn an_import_brought_back_by_redo_still_has_the_autosaves_copy() {
    let dir = fresh_dir("import-stream-redo");
    let (wav, buf, _threshold) = long_wav(&dir);
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    let autosaver = crate::autosave::Autosaver::new(dir.join("Autosave"));
    let autosave = |e: &Engine| {
        autosaver.write(e.session_arc(), None, None);
        autosaver.flush().unwrap();
    };
    autosave(&e);
    std::fs::write(&wav, b"gone").unwrap();
    assert!(e.undo());
    autosave(&e);
    assert!(e.redo());
    let session = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    assert!(e.execute("session.save", &json!({"path": session})).unwrap()["warning"].is_null());
    assert!(same_samples(&only_stream(&e).decode_whole().unwrap(), &buf));
    drop(autosaver);
    let _ = std::fs::remove_dir_all(&dir);
}

/// After Save As and Undo a long import plays the new session's copy. The autosave names that one, not the
/// file in the first session's folder, which can be deleted now that the work was saved elsewhere.
#[test]
fn an_autosave_after_undo_past_a_save_as_names_the_copy_that_plays() {
    let dir = fresh_dir("import-stream-save-as-undo");
    let (wav, buf, _threshold) = long_wav(&dir);
    let session = |folder: &str| dir.join(folder).join("Song.scraft").to_string_lossy().into_owned();
    let mut e = Engine::default();
    crate::io::save_session(&mut e, &session("First")).unwrap();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    e.execute("track.new", &json!({"kind": "audio"})).unwrap();
    crate::io::save_session(&mut e, &session("Second")).unwrap();
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(only_stream(&e).path().starts_with(dir.join("Second")));
    // The autosave below counts only when it is newer than the session, which file times can be too coarse to show.
    let saved = std::fs::OpenOptions::new().write(true).open(session("Second")).unwrap();
    saved.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60)).unwrap();
    drop(saved);
    let autosaves = dir.join("Autosave");
    let autosaver = crate::autosave::Autosaver::new(autosaves.clone());
    autosaver.write(e.session_arc(), e.path.clone(), None);
    autosaver.flush().unwrap();
    drop(autosaver);
    std::fs::remove_dir_all(dir.join("First")).unwrap();
    std::fs::remove_file(&wav).unwrap();
    let mut r = Engine::default();
    let left = crate::autosave::leftovers(&autosaves).remove(0);
    assert_eq!(crate::autosave::recover(&mut r, &left).unwrap(), Vec::<String>::new());
    assert!(same_samples(&only_stream(&r).decode_whole().unwrap(), &buf));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The copy is known again without reading it only while it is the file the save wrote.
#[test]
fn a_save_after_undo_does_not_take_a_replaced_file_for_its_copy() {
    let dir = fresh_dir("import-stream-replaced");
    let (wav, buf, _threshold) = long_wav(&dir);
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    e.execute("track.new", &json!({"kind": "audio"})).unwrap();
    let session = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    crate::io::save_session(&mut e, &session).unwrap();
    let copy = only_stream(&e).path().to_path_buf();
    let len = std::fs::metadata(&copy).unwrap().len();
    std::fs::rename(&copy, dir.join("moved.wav")).unwrap();
    std::fs::write(&copy, vec![0; len as usize]).unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    std::fs::File::options().write(true).open(&copy).unwrap().set_modified(later).unwrap();
    e.execute("edit.undo", &json!({})).unwrap();
    e.execute("session.save", &json!({"path": session})).unwrap();
    let mut back = Engine::default();
    assert!(crate::io::open_session(&mut back, &session).unwrap().is_empty());
    assert!(same_samples(&only_stream(&back).decode_whole().unwrap(), &buf));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A copy renamed only by case since is recorded as it is spelt on disk, so the session still
/// opens on a volume that tells names apart by case.
#[test]
fn a_save_after_undo_takes_the_copys_name_as_it_is_on_disk() {
    let dir = fresh_dir("import-stream-respelt");
    let (wav, _, _threshold) = long_wav(&dir);
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    e.execute("track.new", &json!({"kind": "audio"})).unwrap();
    let session = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    crate::io::save_session(&mut e, &session).unwrap();
    let copy = only_stream(&e).path().to_path_buf();
    let upper = copy.file_name().unwrap().to_string_lossy().to_uppercase();
    std::fs::rename(&copy, copy.with_file_name(&upper)).unwrap();
    e.execute("edit.undo", &json!({})).unwrap();
    e.execute("session.save", &json!({"path": session})).unwrap();
    assert_eq!(e.session().sources[0].path, format!("Audio Files/{upper}"));
    assert_eq!(files_in(&dir.join("Song").join("Audio Files")), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A session folder that can't be written still takes imports, as it did when they were held in
/// memory: Save As can put them somewhere else.
#[test]
fn a_long_import_plays_its_original_when_the_session_folder_cannot_be_written() {
    let dir = fresh_dir("import-stream-refused");
    let (wav, buf, _threshold) = long_wav(&dir);
    let mut e = Engine::default();
    crate::io::save_session(&mut e, &dir.join("Song").join("Song.scraft").to_string_lossy()).unwrap();
    std::fs::write(dir.join("Song").join("Audio Files"), b"in the way").unwrap();
    let imported = e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    assert!(imported["warning"].as_str().is_some_and(|w| w.contains("long.wav")), "{imported}");
    assert_eq!(only_stream(&e).path(), std::path::Path::new(&wav));
    crate::io::save_session(&mut e, &dir.join("Other").join("Other.scraft").to_string_lossy()).unwrap();
    std::fs::remove_file(&wav).unwrap();
    assert!(same_samples(&only_stream(&e).decode_whole().unwrap(), &buf));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Roadmap 6.7: a script can tell which sources play from disk and why each other one does not.
#[test]
fn each_source_reports_whether_it_plays_from_disk_and_why_not() {
    let dir = fresh_dir("report-streams");
    let (wav, buf, _threshold) = long_wav(&dir);
    let write = |name: &str, format, buf: &AudioBuffer| {
        let path = dir.join(name);
        std::fs::write(&path, craft_audio::encode(buf, &EncodeOptions::new(format)).unwrap()).unwrap();
        path.to_string_lossy().into_owned()
    };
    let flac = write("packed.flac", craft_audio::EncodeFormat::Flac, &buf);
    let slow = write("slow.wav", craft_audio::EncodeFormat::Wav, &AudioBuffer { sample_rate: 44_100, channels: buf.channels.clone() });
    let short = write("short.wav", craft_audio::EncodeFormat::Wav, &AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 100]] });
    let session = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    // Not saved yet, so there is no folder a converted copy could go in.
    let mut e = Engine::default();
    for path in [&wav, &flac, &slow, &short] {
        e.execute("file.import_audio", &json!({"path": path})).unwrap();
    }
    let track = e.execute("track.new", &json!({"kind": "instrument"})).unwrap()["tracks"][0].clone();
    e.execute("mix.sampler_load", &json!({"track": track, "path": wav})).unwrap();

    let sources = crate::inspect::session(&e, false)["sources"].clone();
    let streamed: Vec<bool> = sources.as_array().unwrap().iter().map(|s| s["streamed"].as_bool().unwrap()).collect();
    assert_eq!(streamed, [true, false, false, false, false], "{sources:#}");
    assert!(sources[0]["overview_bytes"].as_u64().unwrap() > 0 && sources[0].get("in_memory").is_none(), "{sources:#}");
    let why: Vec<&str> = (1..5).map(|i| sources[i]["in_memory"]["code"].as_str().unwrap()).collect();
    assert_eq!(why, ["format", "sample_rate", "short", "plugin_sample"]);
    let rates = sources[2]["in_memory"]["message"].as_str().unwrap();
    assert!(rates.contains("44100") && rates.contains("48000"), "{rates}");
    #[cfg(any(unix, windows))]
    {
        let media = e.execute("media.sources", &json!({})).unwrap();
        for i in 0..5 {
            assert_eq!((&media[i]["streamed"], &media[i]["in_memory"]), (&sources[i]["streamed"], &sources[i]["in_memory"]));
        }
    }

    let health = e.execute("session.audio_health", &json!({})).unwrap()["streaming"].clone();
    assert_eq!(health["streamed_sources"], 1);
    assert_eq!(health["overview_bytes"], sources[0]["overview_bytes"]);
    assert!(health["cache_bytes"].as_u64() <= health["cache_limit_bytes"].as_u64(), "{health}");

    // The save wrote the converted files as WAV at the session's rate, so they now play from disk.
    // The first source and the sampler's share one file, which the sampler keeps in memory.
    crate::io::save_session(&mut e, &session).unwrap();
    let mut back = Engine::default();
    assert!(crate::io::open_session(&mut back, &session).unwrap().is_empty());
    let sources = crate::inspect::session(&back, false)["sources"].clone();
    let streamed: Vec<bool> = sources.as_array().unwrap().iter().map(|s| s["streamed"].as_bool().unwrap()).collect();
    assert_eq!(streamed, [false, true, true, false, false], "{sources:#}");
    assert_eq!(sources[0]["in_memory"]["code"], "plugin_sample");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A stream whose file can no longer be read says so in both reports.
#[test]
fn a_streamed_source_that_cannot_be_read_is_reported() {
    let dir = fresh_dir("report-stream-fails");
    let (wav, _, _threshold) = long_wav(&dir);
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    let healthy = e.execute("session.audio_health", &json!({})).unwrap();
    assert_eq!(healthy["streaming"]["read_failures"], 0);
    let len = std::fs::metadata(&wav).unwrap().len() as usize;
    std::fs::write(&wav, vec![7; len]).unwrap();
    soundcraft_mix::render_range(e.session(), soundcraft_time::Range::new(0, 4_096), 1_024);
    let source = crate::inspect::session(&e, false)["sources"][0].clone();
    assert!(source["read_failures"].as_u64().unwrap() > 0, "{source}");
    let health = e.execute("session.audio_health", &json!({})).unwrap();
    assert_eq!(health["streaming"]["read_failures"], source["read_failures"]);
    assert_eq!((healthy["healthy"].as_bool(), health["healthy"].as_bool()), (Some(true), Some(false)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A second and a bit of mono, as a long file that is gone once `e` has imported it, beside a
/// short take. Two sources name the long file, each with its own clip, as after a clip is copied
/// between sessions.
fn lost_import(e: &mut Engine, dir: &std::path::Path) -> (String, crate::io::StreamThreshold) {
    let (wav, _, threshold) = long_wav(dir);
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    let short = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 100]] };
    let bytes = craft_audio::encode(&short, &EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
    crate::io::import_audio_bytes(e, "take.wav", &bytes, None, None, 0).unwrap();
    let s = e.session_mut();
    let mut twin = s.sources[0].clone();
    let audio = s.pool.get(twin.id).cloned().unwrap();
    twin.id = soundcraft_model::SourceId(9_000);
    s.pool.insert(twin.id, audio);
    let playlist = s.tracks[0].playlist_mut().unwrap();
    let mut clip = playlist.clips[0].clone();
    (clip.id, clip.start) = (soundcraft_model::ClipId(9_001), clip.start + clip.length);
    if let soundcraft_model::ClipContent::Audio { source, .. } = &mut clip.content {
        *source = twin.id;
    }
    playlist.clips.push(clip);
    s.sources.push(twin);
    std::fs::write(&wav, b"gone").unwrap();
    (wav, threshold)
}

/// Every way to write a session keeps going without a long import whose original is gone, says so
/// once, and links to it.
#[test]
fn a_copy_and_an_export_say_when_an_imports_original_is_gone() {
    let dir = fresh_dir("import-stream-lost");
    let mut e = Engine::default();
    let (_, _threshold) = lost_import(&mut e, &dir);
    let tracks: Vec<u64> = e.session().tracks.iter().map(|t| t.id.0).collect();
    for (command, name) in [("session.save_copy", "Copy"), ("file.export_selected_tracks_as_session", "Export"), ("session.save", "Song")] {
        let path = dir.join(name).join("Song.scraft").to_string_lossy().into_owned();
        let saved = e.execute(command, &json!({"path": path, "tracks": tracks})).unwrap();
        if command == "session.save_copy" {
            assert_eq!(saved["audio_complete"], false);
            assert_eq!(saved["linked_audio"], 2);
        }
        let why = saved["warning"].as_str().unwrap_or_default();
        assert_eq!(why.matches("long.wav").count(), 1, "{command}: {saved}");
        assert_eq!(files_in(&dir.join(name).join("Audio Files")), 1, "{command}: the short take is copied");
        let mut back = Engine::default();
        assert_eq!(crate::io::open_session(&mut back, &path).unwrap().len(), 2, "{command}: both sources of the lost file");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The answer to a save names every import it had to leave out, more than the engine's messages keep.
#[test]
fn a_save_names_every_lost_import() {
    let dir = fresh_dir("import-stream-many-lost");
    let (wav, _, _threshold) = long_wav(&dir);
    let mut e = Engine::default();
    let names: Vec<String> = (0..101).map(|i| format!("lost {i:03}.wav")).collect();
    for name in &names {
        let path = dir.join(name);
        std::fs::copy(&wav, &path).unwrap();
        e.execute("file.import_audio", &json!({"path": path.to_string_lossy()})).unwrap();
        std::fs::write(&path, b"gone").unwrap();
    }
    for (command, folder) in [("file.export_selected_tracks_as_session", "Export"), ("session.save", "Song")] {
        let tracks: Vec<u64> = e.session().tracks.iter().map(|t| t.id.0).collect();
        let path = dir.join(folder).join("Song.scraft").to_string_lossy().into_owned();
        let saved = e.execute(command, &json!({"path": path, "tracks": tracks})).unwrap();
        let why = saved["warning"].as_str().unwrap_or_default();
        let missing: Vec<_> = names.iter().filter(|n| !why.contains(n.as_str())).collect();
        assert!(missing.is_empty(), "{command} says nothing of {missing:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The first save of a long import can fail once its audio is written. After Undo, Redo saves with that
/// file, and another long file of the same name gets one of its own.
#[test]
fn undo_after_a_failed_first_save_keeps_each_long_imports_audio() {
    let dir = fresh_dir("import-stream-failed-first");
    let (wav, buf, _threshold) = long_wav(&dir);
    let other = dir.join("Other").join("long.wav");
    let tone = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; buf.channels[0].len()]; buf.channels.len()] };
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::write(&other, craft_audio::encode(&tone, &EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
    for (folder, again, files) in [("Same", true, 1), ("Another", false, 2)] {
        let session = dir.join(folder).join("Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::default();
        e.execute("file.import_audio", &json!({"path": wav})).unwrap();
        // A folder in the way of the session file: the audio is written, the session isn't.
        std::fs::create_dir_all(&session).unwrap();
        assert!(crate::io::save_session(&mut e, &session).is_err());
        let audio = dir.join(folder).join("Audio Files");
        assert_eq!(files_in(&audio), 1);
        std::fs::remove_dir(&session).unwrap();

        assert!(e.undo());
        if again {
            assert!(e.redo());
        } else {
            e.execute("file.import_audio", &json!({"path": other.to_string_lossy()})).unwrap();
        }
        e.execute("session.save", &json!({"path": session})).unwrap();
        assert_eq!(files_in(&audio), files, "{folder}");
        let mut back = Engine::default();
        assert!(crate::io::open_session(&mut back, &session).unwrap().is_empty());
        for e in [&e, &back] {
            assert!(same_samples(&only_stream(e).decode_whole().unwrap(), if again { &buf } else { &tone }), "{folder}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A folder that can't be made is no reason to lose the rest either, when there is nothing to put in it.
#[test]
fn a_lost_import_alone_needs_no_audio_folder() {
    let dir = fresh_dir("import-stream-no-folder");
    let (wav, _, _threshold) = long_wav(&dir);
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    std::fs::create_dir_all(dir.join("Song")).unwrap();
    std::fs::write(dir.join("Song").join("Audio Files"), b"in the way").unwrap();
    let path = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    assert!(e.execute("session.save", &json!({"path": path})).is_err(), "the original is fine: the folder is what is wrong");
    std::fs::write(&wav, b"gone").unwrap();
    let saved = e.execute("session.save", &json!({"path": path})).unwrap();
    assert!(saved["warning"].as_str().is_some_and(|w| w.contains("long.wav")), "{saved}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// What was saved plays the copies made, also when another import was left out: nothing keeps the
/// other originals, on drives that may be ejected, open.
#[test]
fn a_save_that_leaves_one_import_out_lets_go_of_the_other_originals() {
    let dir = fresh_dir("import-stream-release");
    let mut e = Engine::default();
    let (wav, _threshold) = lost_import(&mut e, &dir);
    let other = dir.join("other.wav");
    let tone = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.2; 20_000]] };
    std::fs::write(&other, craft_audio::encode(&tone, &EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
    e.execute("file.import_audio", &json!({"path": other.to_string_lossy()})).unwrap();
    let path = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    assert!(e.execute("session.save", &json!({"path": path})).unwrap()["warning"].is_string());
    for s in [&e.saved, &e.session_arc()] {
        let plays = |name: &str| {
            let src = s.sources.iter().find(|src| src.name.starts_with(name)).unwrap();
            soundcraft_mix::streamed(s.pool.get(src.id).unwrap()).unwrap().path().to_owned()
        };
        assert!(plays("other").starts_with(dir.join("Song").join("Audio Files")));
        assert_eq!(plays("long"), std::path::Path::new(&wav));
    }
    assert!(e.is_dirty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// An autosave's file that was written again since holds other audio, however alike: it never
/// stands in for an original that is gone.
#[test]
fn a_file_written_over_the_autosaves_copy_does_not_stand_in() {
    let dir = fresh_dir("import-stream-rewritten");
    let (wav, buf, _threshold) = long_wav(&dir);
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    let autosaver = crate::autosave::Autosaver::new(dir.join("Autosave"));
    autosaver.write(e.session_arc(), None, None);
    autosaver.flush().unwrap();
    let session = std::fs::read_dir(dir.join("Autosave")).unwrap().find_map(|f| Some(f.ok()?.path()).filter(|p| p.is_dir())).unwrap();
    let copy = std::fs::read_dir(session.join("Audio Files")).unwrap().next().unwrap().unwrap().path();
    let other = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; buf.channels[0].len()]; 2] };
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
    std::fs::write(&copy, craft_audio::encode(&other, &opts).unwrap()).unwrap();
    std::fs::File::options().write(true).open(&copy).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(1)).unwrap();
    std::fs::write(&wav, b"gone").unwrap();
    let path = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    let saved = e.execute("session.save", &json!({"path": path})).unwrap();
    assert!(saved["warning"].as_str().is_some_and(|w| w.contains("long.wav")), "{saved}");
    drop(autosaver);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Cancel stops an import that would play its original, which is read twice first.
#[test]
fn a_cancelled_import_of_a_long_file_stops() {
    let dir = fresh_dir("import-stream-cancel");
    let (wav, _, _threshold) = long_wav(&dir);
    let large = crate::io::LargeImport::for_session(&Engine::default(), Some(&dir.join("unsaved"))).unwrap();
    assert!(crate::io::decode_import_into(&wav, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).is_ok());
    large.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let read_whole = crate::io::WHOLE_READS.get();
    let err = crate::io::decode_import_into(&wav, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap_err().to_string();
    assert!(err.contains("cancelled"), "{err}");
    assert_eq!(crate::io::WHOLE_READS.get(), read_whole, "nor is it read another way");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A saved copy that may be written but not read back leaves the original playing, and says so.
#[test]
fn a_saved_copy_that_cannot_be_opened_is_reported() {
    let dir = fresh_dir("import-stream-write-only");
    let (wav, _, _threshold) = long_wav(&dir);
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    let (reads, writes) = (dir.join("Read"), dir.join("Write"));
    std::fs::create_dir_all(&reads).unwrap();
    std::fs::create_dir_all(&writes).unwrap();
    let roots = crate::file_access::AutomationRoots::new(&[&reads], &[&writes]).unwrap();
    let path = writes.join("Song.scraft").to_string_lossy().into_owned();
    let saved = crate::file_access::confine(roots.as_ref(), || e.execute("session.save", &json!({"path": path}))).unwrap();
    assert!(saved["warning"].as_str().is_some_and(|w| w.contains("still plays from")), "{saved}");
    assert_eq!(only_stream(&e).path(), std::path::Path::new(&wav));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A long file that can't play from disk as it is (compressed, at another rate, not saying how long
/// it is) is converted while it is imported: the session never holds it in memory, has the samples
/// an in-memory import gives, and saves and opens that one file.
#[test]
fn a_long_import_that_cannot_stream_plays_from_the_file_it_is_converted_into() {
    let dir = fresh_dir("import-convert");
    let flac = tone_flac(&dir, "rate.flac");
    let unknown = unknown_length_flac(&dir, "unknown.flac");
    let (_, wav) = craft_audio::decode(&std::fs::read(&flac).unwrap(), Some("flac")).unwrap();
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
    let other_rate = dir.join("rate.wav").to_string_lossy().into_owned();
    std::fs::write(&other_rate, craft_audio::encode(&wav, &opts).unwrap()).unwrap();
    for (n, (path, rate)) in [(&flac, 48_000), (&flac, 44_100), (&unknown, 48_000), (&other_rate, 48_000)].into_iter().enumerate() {
        let whole = crate::io::decode_import(path, rate, crate::SrcQuality::Better, u64::MAX).unwrap();
        let _threshold = crate::io::StreamThreshold::set(10_000);
        let session = dir.join(format!("Song{n}")).join("Song.scraft").to_string_lossy().into_owned();
        let audio_dir = dir.join(format!("Song{n}")).join("Audio Files");
        let mut e = Engine::default();
        e.session_mut().sample_rate = soundcraft_time::SampleRate::new(rate).unwrap();
        crate::io::save_session(&mut e, &session).unwrap();
        let read_whole = crate::io::WHOLE_READS.get();
        e.execute("file.import_audio", &json!({"path": path})).unwrap();
        assert_eq!(crate::io::WHOLE_READS.get(), read_whole, "{path}: read whole");
        assert!(only_stream(&e).path().starts_with(&audio_dir), "{path}");
        assert!(same_samples(&only_stream(&e).decode_whole().unwrap(), &whole.audio.buffer), "{path} at {rate}");
        crate::io::save_session(&mut e, &session).unwrap();
        assert_eq!(files_in(&audio_dir), 1, "{path}: the save writes no second copy");
        let mut back = Engine::default();
        assert!(crate::io::open_session(&mut back, &session).unwrap().is_empty());
        assert!(same_samples(&only_stream(&back).decode_whole().unwrap(), &whole.audio.buffer), "{path}: opened again");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Where the converted file can't be written, audio that fits in memory still imports.
#[test]
fn a_long_import_that_cannot_be_converted_is_held_in_memory() {
    let dir = fresh_dir("import-convert-refused");
    let files = [tone_flac(&dir, "rate.flac"), unknown_length_flac(&dir, "unknown.flac")];
    let whole = crate::io::decode_import(&files[0], 48_000, crate::SrcQuality::Better, u64::MAX).unwrap();
    let large = large_in(&dir);
    std::fs::write(&large.dir, b"in the way").unwrap();
    let _threshold = crate::io::StreamThreshold::set(10_000);
    for path in &files {
        let d = crate::io::decode_import_into(path, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
        assert!(soundcraft_mix::streamed(&d.audio).is_none() && same_samples(&d.audio.buffer, &whole.audio.buffer), "{path}");
        // A cancelled import stays cancelled: it isn't decoded into memory instead.
        let large = crate::io::LargeImport { dir: dir.join("Free"), cancel: std::sync::Arc::new(true.into()), ..large.clone() };
        assert!(
            crate::io::decode_import_into(path, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large))
                .unwrap_err()
                .to_string()
                .contains("cancelled"),
            "{path}"
        );
        let mut e = Engine::default();
        e.offer_import(d);
        let placed = e.execute("file.import_audio", &json!({"path": path})).unwrap();
        assert!(placed["warning"].is_string(), "{path}: {placed}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A session never saved is autosaved with the file an import was converted into, and recovers it.
#[test]
fn a_converted_import_in_a_session_never_saved_is_recovered() {
    let dir = fresh_dir("import-convert-recover");
    let flac = tone_flac(&dir, "rate.flac");
    let whole = crate::io::decode_import(&flac, 48_000, crate::SrcQuality::Better, u64::MAX).unwrap();
    let _threshold = crate::io::StreamThreshold::set(10_000);
    let mut e = Engine::default();
    let unsaved = dir.join("Autosave").join("Untitled");
    let large = crate::io::LargeImport::for_session(&e, Some(&unsaved)).unwrap();
    let decoded = crate::io::decode_import_into(&flac, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
    e.offer_import(decoded);
    e.execute("file.import_audio", &json!({"path": flac})).unwrap();
    assert!(only_stream(&e).path().starts_with(&unsaved));
    let autosaver = crate::autosave::Autosaver::new(dir.join("Autosave"));
    autosaver.write(e.session_arc(), None, None);
    autosaver.flush().unwrap();
    drop((autosaver, e));
    let left = crate::autosave::leftovers(&dir.join("Autosave"));
    let mut recovered = Engine::default();
    assert!(crate::autosave::recover(&mut recovered, &left[0]).unwrap().is_empty());
    assert!(same_samples(&only_stream(&recovered).decode_whole().unwrap(), &whole.audio.buffer));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A long file copied into a Media Folder plays from a WAV at the session's rate the next time the
/// session is opened: the report is about that file, not about the one it was made from.
#[test]
fn a_copy_in_a_media_folder_is_reported_as_the_file_it_is() {
    let dir = fresh_dir("report-media-folder");
    let media = dir.join("Media");
    std::fs::create_dir(&media).unwrap();
    let (_, buf, _threshold) = long_wav(&dir);
    let slow = dir.join("slow.wav");
    std::fs::write(&slow, craft_audio::encode(&AudioBuffer { sample_rate: 44_100, ..buf }, &EncodeOptions::default()).unwrap()).unwrap();
    let mut e = Engine { catalog_index: Some(dir.join("index.sqlite")), ..Engine::default() };
    e.execute("media.configure", &json!({"enabled": true, "folders": [media]})).unwrap();
    e.execute("file.import_audio", &json!({"path": slow, "media_folder": media})).unwrap();
    let source = crate::inspect::session(&e, false)["sources"][0].clone();

    let file = std::fs::read(source["path"].as_str().unwrap()).unwrap();
    let info = craft_audio::probe(&file, None).unwrap();
    assert_eq!((info.container, info.sample_rate), (craft_audio::Container::Wav, 48_000));
    let session = dir.join("Song.scraft").to_string_lossy().into_owned();
    crate::io::save_session(&mut e, &session).unwrap();
    let mut back = Engine::default();
    assert!(crate::io::open_session(&mut back, &session).unwrap().is_empty());
    assert_eq!(crate::inspect::session(&back, false)["sources"][0]["streamed"], true, "it plays from disk now");

    assert_eq!(source["in_memory"]["code"], "not_reopened", "{source:#}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Listening to a file asks the host to play it and changes nothing else.
#[test]
fn previewing_a_file_leaves_the_session_and_undo_alone() {
    let dir = fresh_dir("preview");
    let flac = tone_flac(&dir, "tone.flac");
    let mut e = Engine::default();
    // Without an audio output (the CLI, headless MCP) the reply says that nothing plays.
    let r = e.execute("file.preview_audio", &json!({"path": flac})).unwrap();
    assert_eq!((&r["sent"], &r["reason"]), (&json!(false), &json!("no_audio_output")));
    assert!(e.transport_requests.is_empty() && e.take_preview().is_none());

    e.live_audio = true;
    let (before, revision) = (e.session().clone(), e.revision);
    // An output that stopped asking for audio plays nothing either.
    e.output_stalled = true;
    assert_eq!(e.execute("file.preview_audio", &json!({"path": flac})).unwrap()["sent"], false);
    assert!(e.transport_requests.is_empty() && e.take_preview().is_none());
    e.output_stalled = false;
    e.execute("file.preview_audio", &json!({"path": flac})).unwrap();
    for at in [json!(-1), json!("2")] {
        assert!(e.execute("file.preview_audio", &json!({"path": flac, "at": at})).is_err());
    }
    for download in [json!("false"), json!(0)] {
        assert!(e.execute("file.preview_audio", &json!({"path": flac, "download": download})).is_err());
    }
    let r = e.execute("file.preview_audio", &json!({"path": flac, "at": 0.25})).unwrap();
    assert_eq!(r["sent"], true);
    assert!(
        matches!(e.transport_requests.as_slice(), [crate::TransportRequest::Preview { at: 0.25, .. }]),
        "only the newest: {:?}",
        e.transport_requests
    );
    let source = e.take_preview().unwrap();
    assert!(source.decoder(|| true).unwrap().0.next_block().unwrap().is_some());
    assert!(*e.session() == before && e.revision == revision && !e.can_undo() && !e.is_dirty());

    // A long file that is no longer wanted isn't read on, also in the middle of one large read.
    let long = dir.join("long.flac");
    let mut bytes = std::fs::read(&flac).unwrap();
    bytes.resize(8 << 20, 0);
    std::fs::write(&long, bytes).unwrap();
    e.execute("file.preview_audio", &json!({"path": long})).unwrap();
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = std::sync::Arc::clone(&asked);
    let opened = e.take_preview().unwrap().decoder(move || count.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4);
    assert!(opened.is_err_and(|e| e.contains("no longer wanted")));
    assert_eq!(asked.load(std::sync::atomic::Ordering::Relaxed), 5, "nothing was read after the refusal");

    // What isn't there is found out by the thread that opens it, and before that for automation.
    let gone = json!({"path": dir.join("gone.wav")});
    e.execute("file.preview_audio", &gone).unwrap();
    assert!(e.take_preview().unwrap().decoder(|| true).is_err());
    e.transport_requests.clear();
    let roots = crate::file_access::AutomationRoots::new(&[&dir], &[]).unwrap();
    assert!(crate::file_access::confine(roots.as_ref(), || e.execute("file.preview_audio", &gone)).is_err());
    let outside = json!({"path": std::env::temp_dir().join("elsewhere.wav")});
    assert!(crate::file_access::confine(roots.as_ref(), || e.execute("file.preview_audio", &outside)).is_err());
    // A preview during playback is refused before anything is sent.
    e.transport.playing = true;
    assert!(e.execute("file.preview_audio", &json!({"path": flac})).unwrap_err().to_string().contains("stop playback"));
    assert!(e.transport_requests.is_empty() && e.take_preview().is_none());
    // What was asked of the transport just before counts, though the host has not done it yet.
    e.execute("transport.stop", &json!({})).unwrap();
    assert_eq!(e.execute("file.preview_audio", &json!({"path": flac})).unwrap()["sent"], true);
    (e.transport_requests, e.transport.playing) = (Vec::new(), false);
    e.execute("transport.play", &json!({})).unwrap();
    assert!(e.execute("file.preview_audio", &json!({"path": flac})).is_err());
    use crate::TransportRequest as R;
    let range = R::PlayRange(soundcraft_time::Range::new(0, 48_000));
    let record = R::Record(Default::default());
    for (asked, plays) in [
        (vec![range], false),
        (vec![record.clone()], false),
        (vec![record.clone(), R::Stop], true),
        (vec![record.clone(), record.clone()], false),
        (vec![R::Stop, record], false),
    ] {
        let said = format!("{asked:?}");
        e.transport_requests = asked;
        assert_eq!(e.execute("file.preview_audio", &json!({"path": flac})).is_ok(), plays, "{said}");
    }
    (e.transport_requests, e.transport.playing, e.transport.recording) = (vec![R::TogglePlay], true, true);
    assert!(e.execute("file.preview_audio", &json!({"path": flac})).is_ok(), "the take has ended by then");
    let _ = std::fs::remove_dir_all(&dir);
}

/// WAV files are read a block at a time however large they are, but not those with compressed samples.
#[test]
fn only_a_large_wav_that_plays_in_blocks_is_looked_into() {
    let dir = fresh_dir("preview-large-wav");
    let (large, most) = (128u32 << 20, 16u64 << 20);
    // PCM, then A-law, a file that is no audio at all, and PCM after a long chunk of something else. Nearly all of
    // each takes no room on the disk.
    for (name, tag, bits, opens, fault, before) in [
        ("Long.wav", 1u16, 16u16, true, false, 0u32),
        ("Long.rf64", 1, 16, true, false, 0),
        ("Long.wav", 6, 8, false, false, 0),
        ("Long.wav", 0, 0, false, true, 0),
        ("Long.wav", 1, 16, false, false, 20 << 20),
    ] {
        let path = dir.join(name);
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((large - 8).to_le_bytes());
        bytes.extend(b"WAVE");
        if before > 0 {
            bytes.extend(b"JUNK");
            bytes.extend(before.to_le_bytes());
            bytes.resize(bytes.len() + before as usize, 0);
        }
        bytes.extend(b"fmt ");
        bytes.extend(18u32.to_le_bytes());
        for v in [tag, 1] {
            bytes.extend(v.to_le_bytes());
        }
        bytes.extend(8_000u32.to_le_bytes());
        bytes.extend((8_000 * u32::from(bits) / 8).to_le_bytes());
        for v in [bits / 8, bits, 0] {
            bytes.extend(v.to_le_bytes());
        }
        bytes.extend(b"data");
        bytes.extend((large - bytes.len() as u32 - 4).to_le_bytes());
        if fault {
            bytes.fill(b'?');
        }
        std::fs::write(&path, bytes).unwrap();
        std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(large.into()).unwrap();
        let pieces = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let count = std::sync::Arc::clone(&pieces);
        let opened = crate::io::PreviewSource::later(&path).at_most(most).decoder(move || {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            true
        });
        // (each is of a megabyte at most)
        assert!(pieces.load(std::sync::atomic::Ordering::Relaxed) < 64, "{tag}: read whole");
        assert_eq!(opened.is_ok(), opens, "{tag}");
        if let Err(e) = opened {
            assert_eq!(crate::io::PreviewSource::sound_file(&e), !fault, "{e}");
        }
    }
    // An AIFF may say what it holds at its end.
    let path = dir.join("Long.aif");
    let audio = craft_audio::AudioBuffer { sample_rate: 8_000, channels: vec![vec![0.5; 100]] };
    let aiff = craft_audio::encode(&audio, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Aiff)).unwrap();
    let at = aiff.windows(4).position(|w| w == b"COMM").unwrap();
    let mut comm = aiff[at..at + 26].to_vec();
    let sound = 32u32 << 20;
    comm[10..14].copy_from_slice(&((sound - 8) / 3).to_be_bytes());
    let mut bytes = b"FORM".to_vec();
    bytes.extend((sound + 38).to_be_bytes());
    bytes.extend(b"AIFFSSND");
    bytes.extend(sound.to_be_bytes());
    std::fs::write(&path, &bytes).unwrap();
    use std::io::{Seek, Write};
    let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.seek(std::io::SeekFrom::Start(20 + u64::from(sound))).unwrap();
    file.write_all(&comm).unwrap();
    drop(file);
    let opened = crate::io::PreviewSource::later(&path).at_most(most).decoder(|| true);
    assert_eq!(opened.unwrap().0.info().frames, u64::from((sound - 8) / 3));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_movie_without_sound_is_not_read_whole() {
    let dir = fresh_dir("preview-silent-movie");
    let movie = dir.join("Shot.mov");
    let mut bytes = soundcraft_video::synth::prores_mov(2).unwrap();
    // The rest is one more box, which takes no room on the disk.
    const SIZE: u64 = 512 << 20;
    bytes.extend(1u32.to_be_bytes());
    bytes.extend(b"free");
    bytes.extend((SIZE - bytes.len() as u64 + 8).to_be_bytes());
    std::fs::write(&movie, bytes).unwrap();
    std::fs::OpenOptions::new().write(true).open(&movie).unwrap().set_len(SIZE).unwrap();
    let pieces = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let count = std::sync::Arc::clone(&pieces);
    let opened = crate::io::PreviewSource::later(&movie).decoder(move || {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        true
    });
    let _ = std::fs::remove_dir_all(&dir);
    assert!(opened.is_err());
    assert!(pieces.load(std::sync::atomic::Ordering::Relaxed) < 100);
}

#[test]
fn the_settings_of_a_track_that_is_left_out_or_deleted_go_with_it() {
    let keys = |e: &Engine| -> BTreeSet<String> { e.session().edit.flags.iter().chain(e.session().edit.values.keys()).cloned().collect() };
    let mut e = Engine::default();
    let [kept, left] = ["Keys", "Bass"].map(|name| {
        e.execute("track.new", &json!({"kind": "instrument", "name": name})).unwrap();
        let before = keys(&e);
        for (command, params) in [
            ("setup.disk_allocation", json!({"track": name, "path": format!("/Volumes/{name}")})),
            ("track.object", json!({"tracks": [name]})),
            ("track.playlist_new", json!({"tracks": [name]})),
            ("track.designate_target_playlist", json!({"tracks": [name]})),
            ("event.midi_track_offsets", json!({"track": name, "offset": 480, "global": 240})),
            ("event.midi_rtp", json!({"tracks": [name], "transpose": 2})),
            ("midi.reference_tracks", json!({"tracks": [name]})),
            ("midi.key_names", json!({"track": name, "names": {"36": "Kick"}})),
            ("track.midi_output", json!({"tracks": [name], "output": "MIDI:3:DIN"})),
            ("mix.record_safe", json!({"tracks": [name], "value": true})),
        ] {
            let had = keys(&e);
            e.execute(command, &params).unwrap();
            assert_ne!(keys(&e), had, "{command} keeps something by the track's number");
        }
        keys(&e).difference(&before).cloned().collect::<BTreeSet<_>>()
    });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Part.scraft").to_string_lossy().into_owned();
    e.execute("file.export_selected_tracks_as_session", &json!({"path": path, "tracks": ["Keys"]})).unwrap();
    let mut part = Engine::default();
    part.execute("session.open", &json!({"path": path})).unwrap();
    let of_both = |e: &Engine| keys(e).intersection(&(&kept | &left)).cloned().collect::<BTreeSet<_>>();
    assert_eq!(of_both(&part), kept, "Selected Tracks as New Session");
    assert_eq!(of_both(&e), &kept | &left, "the open session has both still");
    e.execute("track.delete", &json!({"tracks": ["Bass"]})).unwrap();
    assert_eq!(of_both(&e), kept, "deleted");
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(of_both(&e), &kept | &left, "undone");
    e.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(of_both(&e), kept, "deleted again");
}

fn ltc_wav(dir: &std::path::Path, name: &str, rate: soundcraft_time::FrameRate, seconds: f64) -> String {
    let sample_rate = soundcraft_time::SampleRate::HZ_48000;
    let mut encoder = soundcraft_ltc::Encoder::new(sample_rate, rate, -20.0).unwrap();
    encoder.start(soundcraft_time::Timecode::parse("01:00:00:00").unwrap()).unwrap();
    let mut samples = vec![0.0; (sample_rate.as_f64() * seconds) as usize];
    encoder.fill(&mut samples);
    let buffer = AudioBuffer { sample_rate: sample_rate.hz(), channels: vec![samples] };
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
    let path = dir.join(name);
    std::fs::write(&path, craft_audio::encode(&buffer, &options).unwrap()).unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn read_ltc_reads_a_generated_file() {
    let dir = std::env::temp_dir().join(format!("sc-ltc-read-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = ltc_wav(&dir, "ltc.wav", soundcraft_time::FrameRate::Fps30, 1.0);
    let mut e = Engine::default();
    let read = e.execute("file.read_ltc", &json!({"path": wav, "rate": "30"})).unwrap();
    assert!(read["frames_seen"].as_u64().unwrap() >= 25, "{read}");
    assert_eq!(read["rate"], "30");
    assert_eq!(read["parity_errors"], 0);
    assert_eq!(read["directions"], json!(["forward"]));
    assert!(read["first"].as_str().unwrap().starts_with("01:00:00:"), "{read}");
    assert!(!read["frames"].as_array().unwrap().is_empty());
    assert_eq!(read["truncated"], false);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_ltc_auto_detects_the_rate() {
    let dir = std::env::temp_dir().join(format!("sc-ltc-auto-rate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = ltc_wav(&dir, "ltc25.wav", soundcraft_time::FrameRate::Fps25, 2.0);
    let mut e = Engine::default();
    let read = e.execute("file.read_ltc", &json!({"path": wav})).unwrap();
    assert_eq!(read["rate"], "25", "{read}");
    assert_eq!(read["parity_errors"], 0, "{read}");
    assert!(read["frames_seen"].as_u64().unwrap() >= 40, "{read}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_ltc_auto_detects_the_rate_of_a_short_file() {
    let dir = std::env::temp_dir().join(format!("sc-ltc-auto-short-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = ltc_wav(&dir, "ltc25.wav", soundcraft_time::FrameRate::Fps25, 0.2);
    let mut e = Engine::default();
    let read = e.execute("file.read_ltc", &json!({"path": wav})).unwrap();
    assert_eq!(read["rate"], "25", "{read}");
    assert_eq!(read["parity_errors"], 0, "{read}");
    assert!(read["frames_seen"].as_u64().unwrap() >= 3, "{read}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_ltc_rejects_an_invalid_channel() {
    let dir = std::env::temp_dir().join(format!("sc-ltc-channel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = ltc_wav(&dir, "ltc.wav", soundcraft_time::FrameRate::Fps30, 1.0);
    let mut e = Engine::default();
    for channel in [json!(-1), json!(1.5), json!("0")] {
        let err = e.execute("file.read_ltc", &json!({"path": wav, "channel": channel})).unwrap_err();
        assert!(format!("{err}").contains("channel"), "{err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_ltc_rejects_an_invalid_speed() {
    let dir = std::env::temp_dir().join(format!("sc-ltc-speed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = ltc_wav(&dir, "ltc.wav", soundcraft_time::FrameRate::Fps30, 1.0);
    let mut e = Engine::default();
    for speed in [json!("2"), json!(null)] {
        let err = e.execute("file.read_ltc", &json!({"path": wav, "speed": speed})).unwrap_err();
        assert!(format!("{err}").contains("speed"), "{err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_ltc_checks_its_parameters_before_reading_the_file() {
    let mut e = Engine::default();
    let missing = std::env::temp_dir().join(format!("sc-ltc-missing-{}.wav", std::process::id())).to_string_lossy().into_owned();
    for (key, value) in [("channel", json!(-1)), ("speed", json!("2")), ("rate", json!("12"))] {
        let err = e.execute("file.read_ltc", &json!({"path": missing, key: value})).unwrap_err();
        assert!(format!("{err}").contains(key), "{err}");
    }
}

#[test]
fn read_ltc_bytes_refuses_a_file_past_the_byte_limit() {
    let dir = std::env::temp_dir().join(format!("sc-ltc-bytes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("data.bin");
    std::fs::write(&file, [0u8; 16]).unwrap();
    let path = file.to_string_lossy().into_owned();
    assert_eq!(super::read_ltc_bytes(&path, 16).unwrap().len(), 16, "a file of exactly the limit is read");
    assert_eq!(super::read_ltc_bytes(&path, 17).unwrap().len(), 16);
    let err = super::read_ltc_bytes(&path, 15).unwrap_err();
    assert!(format!("{err}").contains("too large"), "{err}");
    assert!(super::read_ltc_bytes(&dir.join("missing.wav").to_string_lossy(), 16).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_ltc_finds_no_frames_in_plain_audio() {
    let dir = std::env::temp_dir().join(format!("sc-ltc-tone-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = tone_wav(&dir, "tone.wav");
    let mut e = Engine::default();
    let read = e.execute("file.read_ltc", &json!({"path": wav, "rate": "30"})).unwrap();
    assert_eq!(read["frames_seen"], 0, "{read}");
    assert!(read["first"].is_null());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stripe_ltc_writes_a_wav_that_read_ltc_decodes() {
    let dir = std::env::temp_dir().join(format!("sc-ltc-stripe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ltc.wav");
    let mut e = Engine::default();
    let written = e
        .execute(
            "file.stripe_ltc",
            &json!({
                "path": path.to_string_lossy(),
                "start": "01:02:03:04",
                "seconds": 1.0,
                "rate": "30",
                "sample_rate": 48000,
                "level_db": -20,
            }),
        )
        .unwrap();
    assert_eq!(written["path"], path.to_string_lossy().as_ref());
    assert_eq!(written["channels"], 1);
    assert_eq!(written["sample_rate"], 48000);
    assert_eq!(written["frames"], 48_000);
    assert_eq!(written["rate"], "30");
    assert_eq!(written["start"], "01:02:03:04");
    assert_eq!(written["level_db"].as_f64().unwrap().round() as i64, -20);
    let bytes = std::fs::read(&path).unwrap();
    let (info, buffer) = craft_audio::decode(&bytes, Some("wav")).unwrap();
    assert_eq!(info.sample_rate, 48_000);
    assert_eq!(buffer.channels.len(), 1);
    assert_eq!(buffer.channels[0].len(), 48_000);
    let read = e.execute("file.read_ltc", &json!({"path": path.to_string_lossy(), "rate": "30"})).unwrap();
    assert_eq!(read["rate"], "30", "{read}");
    assert_eq!(read["parity_errors"], 0, "{read}");
    assert_eq!(read["errors"], 0, "{read}");
    assert_eq!(read["directions"], json!(["forward"]), "{read}");
    assert!(read["frames_seen"].as_u64().unwrap() >= 29, "{read}");
    assert_eq!(read["first"], "01:02:03:04", "{read}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stripe_ltc_round_trips_every_supported_rate() {
    let dir = std::env::temp_dir().join(format!("sc-ltc-stripe-rates-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut e = Engine::default();
    for (i, rate) in soundcraft_ltc::SUPPORTED_RATES.into_iter().enumerate() {
        let path = dir.join(format!("ltc-{i}.wav"));
        let params = json!({
            "path": path.to_string_lossy(),
            "start": "01:02:03:04",
            "seconds": 0.5,
            "rate": rate.label(),
            "sample_rate": 48000,
            "replace": true,
        });
        let written = e.execute("file.stripe_ltc", &params).unwrap();
        assert_eq!(written["rate"], rate.label());
        let read = e.execute("file.read_ltc", &json!({"path": path.to_string_lossy(), "rate": rate.label()})).unwrap();
        assert_eq!(read["rate"], rate.label(), "{rate:?}: {read}");
        assert_eq!(read["parity_errors"], 0, "{rate:?}: {read}");
        assert_eq!(read["errors"], 0, "{rate:?}: {read}");
        assert!(read["frames_seen"].as_u64().unwrap() >= 10, "{rate:?}: {read}");
        let expected = if rate.is_drop() { "01:02:03;04" } else { "01:02:03:04" };
        assert_eq!(read["first"], expected, "{rate:?}: {read}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stripe_ltc_refuses_to_replace_without_replace_and_validates_parameters() {
    let dir = std::env::temp_dir().join(format!("sc-ltc-stripe-guards-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ltc.wav");
    let path_str = path.to_string_lossy().into_owned();
    let mut e = Engine::default();
    e.execute("file.stripe_ltc", &json!({"path": path_str, "seconds": 0.1})).unwrap();
    std::fs::write(&path, b"keep").unwrap();
    let err = e.execute("file.stripe_ltc", &json!({"path": path_str, "seconds": 0.1})).unwrap_err();
    assert!(format!("{err}").contains("replace"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), b"keep");
    e.execute("file.stripe_ltc", &json!({"path": path_str, "seconds": 0.1, "replace": true})).unwrap();
    assert_ne!(std::fs::read(&path).unwrap(), b"keep");

    let cases = [
        (json!({"path": dir.join("x.aiff").to_string_lossy()}), "wav"),
        (json!({"path": path_str, "start": "00:01:00:00", "rate": "29.97 Drop", "replace": true}), "timecode"),
        (json!({"path": path_str, "start": 123, "replace": true}), "start"),
        (json!({"path": path_str, "seconds": 0.0, "replace": true}), "seconds"),
        (json!({"path": path_str, "seconds": 3601.0, "replace": true}), "at most"),
        (json!({"path": path_str, "level_db": 1.0, "replace": true}), "level_db"),
        (json!({"path": path_str, "rate": "60", "replace": true}), "LTC does not support"),
        (json!({"path": path_str, "sample_rate": 44100.5, "replace": true}), "sample_rate"),
    ];
    for (params, expected) in cases {
        let err = e.execute("file.stripe_ltc", &params).unwrap_err();
        assert!(format!("{err}").contains(expected), "{expected} missing from {err} for {params}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stripe_ltc_refuses_to_replace_session_media_or_the_open_session() {
    let dir = std::env::temp_dir().join(format!("sc-ltc-stripe-session-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // A clip's recording in the saved session's Audio Files folder.
    let (mut e, _) = tone_engine();
    let song = dir.join("Song.scraft");
    e.execute("session.save_as", &json!({"path": song.to_string_lossy()})).unwrap();
    let media = std::fs::read_dir(dir.join("Audio Files")).unwrap().flatten().next().unwrap().path();
    let original = std::fs::read(&media).unwrap();
    let err = e.execute("file.stripe_ltc", &json!({"path": media.to_string_lossy(), "seconds": 0.1, "replace": true})).unwrap_err();
    assert!(format!("{err}").contains("used by session media"), "{err}");
    assert!(format!("{err}").contains("file.stripe_ltc"), "{err}");
    assert_eq!(std::fs::read(&media).unwrap(), original, "the clip's audio was changed");
    // The write step rechecks too, in case the destination changed while the file was encoded.
    let err = write_ltc_file(&e, "file.stripe_ltc", media.to_str().unwrap(), b"replacement", true).unwrap_err();
    assert!(format!("{err}").contains("used by session media"), "{err}");
    assert_eq!(std::fs::read(&media).unwrap(), original, "the clip's audio was changed at the write step");

    // A linked recording outside the session folder.
    let linked = dir.join("Linked.wav");
    std::fs::write(&linked, &original).unwrap();
    let (_, audio) = craft_audio::decode(&original, Some("wav")).unwrap();
    let session = e.session_mut();
    let id = crate::io::add_source(session, "Linked", audio, Some("Linked.wav"), soundcraft_model::FileFormat::Wav);
    let source = session.sources.iter_mut().find(|source| source.id == id).unwrap();
    source.reference.external = true;
    source.reference.location = Some(Ok(linked.clone()));
    let err = e.execute("file.stripe_ltc", &json!({"path": linked.to_string_lossy(), "seconds": 0.1, "replace": true})).unwrap_err();
    assert!(format!("{err}").contains("used by session media"), "{err}");
    assert_eq!(std::fs::read(&linked).unwrap(), original, "the linked recording was changed");

    // The open session itself, saved with a .wav name.
    let wav_session = dir.join("Song.wav");
    let mut fresh = Engine::default();
    fresh.execute("session.save_as", &json!({"path": wav_session.to_string_lossy()})).unwrap();
    let saved = std::fs::read(&wav_session).unwrap();
    let err = fresh.execute("file.stripe_ltc", &json!({"path": wav_session.to_string_lossy(), "seconds": 0.1, "replace": true})).unwrap_err();
    assert!(format!("{err}").contains("other than the open session"), "{err}");
    assert!(format!("{err}").contains("file.stripe_ltc"), "{err}");
    assert_eq!(std::fs::read(&wav_session).unwrap(), saved, "the session file was changed");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stripe_ltc_respects_the_write_root() {
    let base = std::env::temp_dir().join(format!("sc-ltc-stripe-root-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let allowed = base.join("allowed");
    let outside = base.join("outside");
    std::fs::create_dir_all(&allowed).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let roots = crate::file_access::AutomationRoots::new(&[&allowed], &[&allowed]).unwrap();
    let blocked = outside.join("ltc.wav");
    let result = crate::file_access::confine(roots.as_ref(), || {
        let mut e = Engine::default();
        e.execute("file.stripe_ltc", &json!({"path": blocked.to_string_lossy(), "seconds": 0.1}))
    });
    assert!(result.is_err());
    assert!(!blocked.exists());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn read_ltc_reports_reverse_direction() {
    let dir = std::env::temp_dir().join(format!("sc-ltc-reverse-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = ltc_wav(&dir, "ltc.wav", soundcraft_time::FrameRate::Fps30, 2.0);
    let bytes = std::fs::read(&path).unwrap();
    let (info, buffer) = craft_audio::decode(&bytes, Some("wav")).unwrap();
    let mut samples = buffer.channels.first().cloned().unwrap_or_default();
    samples.reverse();
    let reversed_buffer = AudioBuffer { sample_rate: info.sample_rate, channels: vec![samples] };
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
    let reversed = dir.join("reversed.wav");
    std::fs::write(&reversed, craft_audio::encode(&reversed_buffer, &options).unwrap()).unwrap();
    let mut e = Engine::default();
    let read = e.execute("file.read_ltc", &json!({"path": reversed.to_string_lossy(), "rate": "30"})).unwrap();
    assert!(read["frames_seen"].as_u64().unwrap() > 20, "{read}");
    assert!(read["directions"].as_array().unwrap().iter().any(|value| value == "reverse"), "{read}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #882: small compressed files that don't fit in memory together are held to one limit. In a saved
/// session the one past it is converted to a file and plays from disk; without a folder to convert
/// into it is refused, and the session stays as it was. Audio decoded ahead, before the session
/// filled up, is held to it as well.
#[test]
fn imports_share_what_one_session_may_hold_in_memory() {
    let dir = fresh_dir("import-shared-limit");
    let flac = unknown_length_flac(&dir, "stream.flac");
    let d = crate::io::decode_import(&flac, 48_000, crate::SrcQuality::Better, u64::MAX).unwrap();
    let one = (d.frames() * d.audio.buffer.channels.len()) as u64;
    let _room = crate::io::SessionAudioLimit::set(one + one / 2);
    let import = |e: &mut Engine| e.execute("file.import_audio", &json!({"path": flac}));
    let from_disk = |e: &Engine| -> Vec<bool> {
        let s = e.session();
        s.sources.iter().map(|x| soundcraft_mix::streamed(s.pool.get(x.id).unwrap()).is_some()).collect()
    };
    let mut e = Engine::default();
    import(&mut e).unwrap();
    for ahead in [false, true] {
        if ahead {
            e.offer_import(d.clone());
        }
        let err = import(&mut e).unwrap_err().to_string();
        assert!(err.contains("too large"), "{err}");
        assert_eq!((e.session().sources.len(), e.session().tracks.len()), (1, 1));
    }
    crate::io::save_session(&mut e, &dir.join("Song/Song.scraft").to_string_lossy()).unwrap();
    import(&mut e).unwrap();
    e.offer_import(d);
    import(&mut e).unwrap();
    assert_eq!(from_disk(&e), [false, true, true]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #882: a Sampler's sample counts towards the same limit, and is refused past it.
#[test]
fn samples_count_towards_what_a_session_may_hold() {
    let dir = fresh_dir("sample-shared-limit");
    let wav = dir.join("a.wav");
    let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
    std::fs::write(&wav, craft_audio::encode(&audio, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
    let mut e = Engine::default();
    e.execute("file.import_audio", &json!({"path": wav})).unwrap();
    let _room = crate::io::SessionAudioLimit::set(960);
    let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let load = |e: &mut Engine| e.execute("mix.sampler_load", &json!({"track": t, "path": wav}));
    load(&mut e).unwrap();
    let err = load(&mut e).unwrap_err().to_string();
    assert!(err.contains("already in the session"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file that ends early while it is copied into the session (its drive is gone, say) is not placed as
/// if that were all of it.
#[test]
fn a_long_import_whose_file_ends_while_it_is_copied_says_so() {
    let dir = fresh_dir("import-stream-ends-early");
    let wav = dir.join("long.wav");
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 20_000_000]] };
    std::fs::write(&wav, craft_audio::encode(&buf, &EncodeOptions::default()).unwrap()).unwrap();
    let mut e = Engine::default();
    crate::io::save_session(&mut e, &dir.join("Song").join("Song.scraft").to_string_lossy()).unwrap();
    let (copy, source) = (dir.join("Song").join("Audio Files").join("long.wav"), wav.clone());
    let cut = std::thread::spawn(move || {
        while std::fs::metadata(&copy).map_or(0, |m| m.len()) == 0 {
            std::thread::yield_now();
        }
        let file = std::fs::File::options().write(true).open(source).unwrap();
        file.set_len(file.metadata().unwrap().len() / 4 * 3).unwrap();
    });
    let imported = e.execute("file.import_audio", &json!({"path": wav.to_string_lossy()})).unwrap();
    cut.join().unwrap();
    assert!(imported["warning"].is_string(), "{} of 20000000 frames, and no warning", e.session().sources[0].frames);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A compressed file that ends early while it is converted is not placed with silence for the rest, as if that
/// were its audio.
#[test]
fn a_long_mp3_that_ends_while_it_is_converted_says_so() {
    let dir = fresh_dir("import-mp3-ends-early");
    let mp3 = dir.join("long.mp3");
    // Frames of silence (Layer III, 128 kbit/s, 44.1 kHz, mono), as no MP3 encoder is built in.
    let mut frame = vec![0u8; 417];
    frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0xC0]);
    std::fs::write(&mp3, frame.repeat(20_000)).unwrap();
    let mut e = Engine::default();
    crate::io::save_session(&mut e, &dir.join("Song").join("Song.scraft").to_string_lossy()).unwrap();
    let (copy, source) = (dir.join("Song").join("Audio Files").join("long.wav"), mp3.clone());
    let cut = std::thread::spawn(move || {
        while std::fs::metadata(&copy).map_or(0, |m| m.len()) == 0 {
            std::thread::yield_now();
        }
        let file = std::fs::File::options().write(true).open(source).unwrap();
        file.set_len(file.metadata().unwrap().len() / 2).unwrap();
    });
    let imported = e.execute("file.import_audio", &json!({"path": mp3.to_string_lossy()})).unwrap();
    cut.join().unwrap();
    assert!(imported["warning"].is_string(), "half of it is silence, and no warning: {imported}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn with_track(name: &str) -> Engine {
    let mut e = Engine::default();
    add_track(&mut e, name);
    e
}

fn add_track(e: &mut Engine, name: &str) {
    e.execute("track.new", &json!({"count": 1, "format": "mono", "name": name})).unwrap();
}

/// Two copies of the app with one session open: a save of the second doesn't replace what the first
/// saved, unless told to.
#[test]
fn a_save_does_not_replace_what_another_copy_saved() {
    let dir = tempfile::tempdir().unwrap();
    let song = dir.path().join("Song.scraft");
    let mut first = with_track("Kick");
    first.execute("session.save_as", &json!({"path": song})).unwrap();
    let mut second = Engine::default();
    second.execute("session.open", &json!({"path": song})).unwrap();
    add_track(&mut second, "Vocals");
    second.execute("session.save", &json!({})).unwrap();
    let theirs = std::fs::read(&song).unwrap();

    add_track(&mut first, "Bass");
    for (id, params, why) in [
        ("session.save", json!({}), "changed outside this session"),
        ("session.save_as", json!({"path": song}), "changed outside this session"),
        ("session.save_copy", json!({"path": song}), "choose a destination other than the open session"),
    ] {
        let refused = first.execute(id, &params).unwrap_err().to_string();
        assert!(refused.contains(why), "{id}: {refused}");
        assert_eq!(std::fs::read(&song).unwrap(), theirs, "{id}");
    }
    assert!(first.is_dirty());

    first.execute("session.save", &json!({"replace": true})).unwrap();
    add_track(&mut first, "Keys");
    first.execute("session.save", &json!({})).unwrap();
    assert!(second.execute("session.save", &json!({})).is_err(), "now the other copy holds the older session");
    second.execute("session.revert", &json!({"replace": true})).unwrap();
    second.execute("session.save", &json!({})).unwrap();
}

/// Nothing was changed elsewhere: a newer date, a file that is gone and what this session wrote to its own file.
#[test]
fn a_save_goes_ahead_when_nothing_else_changed_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let song = dir.path().join("Song.scraft");
    let mut e = with_track("Kick");
    e.execute("session.save_as", &json!({"path": song})).unwrap();
    let mut change_and_save = |what: &str, change: &dyn Fn(&mut Engine)| {
        change(&mut e);
        add_track(&mut e, what);
        e.execute("session.save", &json!({})).unwrap_or_else(|err| panic!("{what}: {err}"));
    };
    change_and_save("written again as it was", &|_| std::fs::write(&song, std::fs::read(&song).unwrap()).unwrap());
    change_and_save("gone", &|_| std::fs::remove_file(&song).unwrap());
    change_and_save("a template over itself", &|e| {
        e.execute("session.save_template", &json!({"path": song, "replace": true})).unwrap();
    });
}

/// With only a write root the file can't be read, and a refusal would tell that it changed.
#[test]
fn a_save_into_a_folder_that_can_not_be_read_compares_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let song = dir.path().join("Song.scraft");
    let mut e = with_track("Kick");
    e.execute("session.save_as", &json!({"path": song})).unwrap();
    std::fs::write(&song, b"something else").unwrap();
    let roots = crate::file_access::AutomationRoots::new(&[], &[dir.path()]).unwrap();
    crate::file_access::confine(roots.as_ref(), || e.execute("session.save", &json!({}))).unwrap();
}
