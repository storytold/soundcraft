//! Linked audio, and recordings found again in the Media Folders by the identity in their file.
#![cfg(any(unix, windows))]

use craft_audio::{AudioBuffer, BwfInfo, BwfUmid, EncodeOptions, encode};
use craft_media::mxf::{OpAtomPcm, PackageIds, write_opatom_pcm};
use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::autosave::{self, Autosaver, PlanKept};
use soundcraft_engine::file_access::{AutomationRoots, confine};
use soundcraft_engine::io::{self, Recording, Take};
use soundcraft_engine::managed::Refresh;
use soundcraft_model::{Source, TrackId};
use soundcraft_time::Range;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A mono OP-Atom recording: `seed` is its identity, `polarity` its audio.
fn mxf(seed: &str, polarity: i32) -> Vec<u8> {
    let ids = PackageIds::from_seed(seed, "Dialogue");
    let opts = OpAtomPcm { sample_rate: 48_000, bits: 24, channels: 1, edit_rate: None, ids, timecode: None };
    let samples = (0..4096).map(|n| polarity * (1_000_000 + (n % 97) * 10_000)).collect::<Vec<_>>();
    write_opatom_pcm(&opts, &samples).unwrap()
}

/// A Broadcast Wave holding `level`, with an identity when `uid` is given.
fn wave(uid: Option<[u8; 16]>, level: f32) -> Vec<u8> {
    let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4000]] };
    let opts = match uid {
        Some(uid) => EncodeOptions::default().with_bwf(BwfInfo::default().with_umid(BwfUmid::from_material_uuid(uid))),
        None => EncodeOptions::default(),
    };
    encode(&audio, &opts).unwrap()
}

fn render(e: &Engine) -> Vec<Vec<f32>> {
    soundcraft_mix::render_range(e.session(), Range::new(0, 3000), 128)
}

fn scratch() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_owned();
    (tmp, dir)
}

fn folder(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    fs::create_dir(&path).unwrap();
    path
}

fn run(e: &mut Engine, id: &str, params: Value) -> Value {
    e.execute(id, &params).unwrap_or_else(|err| panic!("{id}: {err}"))
}

/// An app's engine on a computer with these Media Folders.
fn engine(dir: &Path, folders: &[&PathBuf]) -> Engine {
    let mut e = Engine::default();
    e.catalog_index = Some(dir.join("index.sqlite"));
    run(&mut e, "media.configure", json!({"enabled": true, "folders": folders}));
    e
}

fn link(e: &mut Engine, path: &Path) -> Value {
    run(e, "file.import_audio", json!({"path": path, "link": true}))["imported"][0].clone()
}

fn location(src: &Source) -> Result<&Path, &str> {
    src.reference.location.as_ref().expect("a linked source says where it is").as_deref().map_err(String::as_str)
}

fn online(e: &Engine) -> bool {
    e.session().sources.iter().all(|src| e.session().pool.contains(src.id))
}

/// A mix made on a shuttle drive opens on a stage that holds the recording under another name,
/// next to another recording under the old one.
#[test]
fn a_recording_is_found_on_another_drive_and_its_edits_survive_while_it_is_offline() {
    let (_tmp, dir) = scratch();
    let (shuttle, stage) = (folder(&dir, "Z Shuttle"), folder(&dir, "A Stage"));
    let (original, moved) = (shuttle.join("take.mxf"), stage.join("renamed.mxf"));
    let bytes = mxf("boom", 1);
    fs::write(&original, &bytes).unwrap();
    fs::write(&moved, &bytes).unwrap();
    fs::write(stage.join("take.mxf"), mxf("lav", -1)).unwrap();
    let session = dir.join("mix.scraft");

    let mut e = engine(&dir, &[&shuttle, &stage]);
    assert_eq!(run(&mut e, "media.refresh", json!({}))["files"].as_array().unwrap().len(), 3);
    let linked = link(&mut e, &original);
    run(&mut e, "edit.trim_to_selection", json!({"tracks": [linked["track"]], "start": 512, "end": 2048}));
    let expected = render(&e);
    assert!(expected[0][768] > 0.01 && expected[0][..512].iter().all(|v| *v == 0.0));
    run(&mut e, "session.save", json!({"path": session}));
    let saved = e.session().sources[0].clone();
    let edits = e.session().tracks[0].clips().to_vec();
    assert_eq!(location(&saved), Ok(original.as_path()));

    fs::rename(&shuttle, dir.join("disconnected")).unwrap();
    let mut without = Engine::default();
    run(&mut without, "session.open", json!({"path": session}));
    assert!(!online(&without) && location(&without.session().sources[0]).is_err());

    let open = || {
        let mut e = engine(&dir, &[&shuttle, &stage]);
        run(&mut e, "session.open", json!({"path": session}));
        e
    };
    let mut e = open();
    assert_eq!(location(&e.session().sources[0]), Ok(moved.as_path()));
    assert_eq!(e.session().tracks[0].clips(), edits);
    assert_eq!(render(&e), expected);
    run(&mut e, "session.save", json!({}));
    assert_eq!(e.session().sources[0].path, saved.path, "the session keeps the path it was made with");

    // The same identity on other audio is not the recording.
    fs::write(&moved, mxf("boom", -1)).unwrap();
    let mut e = open();
    assert_eq!(run(&mut e, "media.refresh", json!({}))["brought_online"], json!([]));
    let why = location(&e.session().sources[0]).unwrap_err().to_owned();
    assert!(why.contains("conflict") && why.contains("renamed.mxf"), "{why}");
    run(&mut e, "session.save", json!({}));
    let mut e = open();
    assert_eq!(e.session().tracks[0].clips(), edits, "offline edits are saved");

    // It comes back in place, for Undo too, and that is not an edit.
    run(&mut e, "edit.trim_to_selection", json!({"tracks": [linked["track"]], "start": 600, "end": 2000}));
    fs::write(&moved, &bytes).unwrap();
    // Two same-size rewrites within one kernel clock tick keep the file's stamp, and the catalog
    // its old digest. A real restore comes later (#2970).
    let later = fs::metadata(&moved).unwrap().modified().unwrap() + Duration::from_secs(1);
    fs::File::options().write(true).open(&moved).unwrap().set_modified(later).unwrap();
    assert_eq!(run(&mut e, "media.refresh", json!({}))["brought_online"], json!([saved.id]));
    assert!(online(&e));
    run(&mut e, "edit.undo", json!({}));
    assert_eq!(render(&e), expected);
    assert!(!e.is_dirty());
    assert!(!dir.join("Audio Files").exists(), "linked audio is never copied");
    assert_eq!(fs::read(&moved).unwrap(), bytes);
}

#[test]
fn a_session_whose_recordings_are_in_place_does_not_use_the_catalog() {
    let (_tmp, dir) = scratch();
    let media = folder(&dir, "Media");
    let path = media.join("take.wav");
    fs::write(&path, wave(Some([7; 16]), 0.25)).unwrap();
    let session = dir.join("mix.scraft");
    let mut e = engine(&dir, &[&media]);
    link(&mut e, &path);
    assert!(e.session().sources[0].media_identity.is_some());
    run(&mut e, "session.save", json!({"path": session}));

    fs::write(dir.join("index.sqlite"), b"not a database, whatever wrote it").unwrap();
    let mut e = engine(&dir, &[&media]);
    assert_eq!(run(&mut e, "session.open", json!({"path": session}))["missing"], json!([]));
    fs::remove_file(&path).unwrap();
    let missing = run(&mut e, "session.open", json!({"path": session}))["missing"].to_string();
    assert!(missing.contains("take.wav") && missing.contains("catalog"), "{missing}");
}

#[test]
fn a_moved_wave_is_found_and_the_file_at_its_old_path_is_not_taken_for_it() {
    let (_tmp, dir) = scratch();
    let folders = [folder(&dir, "Cart"), folder(&dir, "Stage")];
    let source = folders[0].join("take.wav");
    fs::write(&source, wave(Some([7; 16]), 0.375)).unwrap();
    let session = dir.join("wave.scraft");
    let mut e = engine(&dir, &[&folders[0], &folders[1]]);
    link(&mut e, &source);
    run(&mut e, "session.save", json!({"path": session}));
    let moved = folders[1].join("renamed.wav");
    fs::rename(&source, &moved).unwrap();

    for decoy in [None, Some(wave(None, -0.5)), Some(wave(Some([8; 16]), -0.5)), Some(wave(Some([9; 16]), -0.5)[..60].to_vec())] {
        if let Some(decoy) = decoy {
            fs::write(&source, decoy).unwrap();
        }
        // No index (as in the CLI): the folders are searched when a recording is missing.
        let mut r = Engine::default();
        run(&mut r, "media.configure", json!({"enabled": true, "folders": folders}));
        assert_eq!(run(&mut r, "session.open", json!({"path": session}))["missing"], json!([]));
        assert_eq!(location(&r.session().sources[0]), Ok(moved.as_path()));
        assert!(render(&r)[0][10] > 0.1);
    }
}

#[test]
fn an_ordinary_link_rejects_a_different_take_at_the_saved_path() {
    let (_tmp, dir) = scratch();
    let path = dir.join("take.wav");
    let media = folder(&dir, "Media");
    let session = dir.join("mix.scraft");
    let original = wave(None, 0.375);
    fs::write(&path, &original).unwrap();
    let mut e = engine(&dir, &[&media]);
    link(&mut e, &path);
    run(&mut e, "session.save", json!({"path": session}));

    let mut opened = engine(&dir, &[&media]);
    assert_eq!(run(&mut opened, "session.open", json!({"path": session}))["missing"], json!([]));
    assert_eq!(render(&opened), render(&e));
    assert!(opened.session().sources[0].media_identity.is_none());

    // Even an exact copy in a Media Folder cannot authorize relocating an unidentified link.
    fs::write(media.join("take.wav"), &original).unwrap();
    fs::write(&path, wave(None, -0.5)).unwrap();
    let mut changed = engine(&dir, &[&media]);
    let missing = run(&mut changed, "session.open", json!({"path": session}))["missing"].to_string();
    assert!(missing.contains("take.wav") && missing.contains("changed"), "{missing}");
    assert!(!online(&changed));
    assert!(location(&changed.session().sources[0]).is_err());
    run(&mut changed, "session.save", json!({}));
    assert!(!dir.join("Audio Files").exists());
    assert!(!dir.join("index.sqlite").exists());
    assert_eq!(fs::read(&path).unwrap(), wave(None, -0.5));
    fs::write(&path, original).unwrap();
    assert_eq!(run(&mut changed, "session.open", json!({"path": session}))["missing"], json!([]));
    assert_eq!(render(&changed), render(&e));
}

#[test]
fn an_old_link_without_a_digest_does_not_validate_another_link_at_the_same_path() {
    let (_tmp, dir) = scratch();
    let path = dir.join("take.wav");
    let session = dir.join("mix.scraft");
    fs::write(&path, wave(Some([5; 16]), 0.25)).unwrap();
    let mut e = Engine::default();
    link(&mut e, &path);
    link(&mut e, &path);
    assert!(e.session().sources[1].media_identity.is_none(), "outside Media Folders");
    e.session_mut().sources[0].reference.digest = None;
    run(&mut e, "session.save", json!({"path": session}));
    fs::write(&path, wave(Some([5; 16]), -0.5)).unwrap();
    let mut opened = Engine::default();
    let result = run(&mut opened, "session.open", json!({"path": session}));
    let s = opened.session();
    assert!(s.pool.contains(s.sources[0].id), "a legacy link still opens by path");
    assert!(!s.pool.contains(s.sources[1].id), "cached path-only audio must not satisfy a verified link");
    assert_eq!(result["missing"].as_array().unwrap().len(), 1);
}

#[test]
fn a_linked_file_stays_where_it_is_when_its_session_is_saved_copied_or_imported() {
    let (_tmp, dir) = scratch();
    let path = dir.join("external.wav");
    let bytes = wave(None, 0.25);
    fs::write(&path, &bytes).unwrap();
    let mut e = Engine::default();
    link(&mut e, &path);
    let audio_folders = |names: &[&str]| names.iter().filter(|n| dir.join(n).join("Audio Files").exists()).count();
    let session = folder(&dir, "A").join("mix.scraft");
    run(&mut e, "session.save", json!({"path": session}));
    run(&mut e, "session.save_copy", json!({"path": folder(&dir, "B").join("copy.scraft")}));
    let mut other = Engine::default();
    run(&mut other, "file.import_session_data", json!({"path": session}));
    run(&mut other, "session.save", json!({"path": folder(&dir, "C").join("other.scraft")}));
    assert_eq!(audio_folders(&["A", "B", "C"]), 0);
    for session in [session, dir.join("B/copy.scraft"), dir.join("C/other.scraft")] {
        let mut r = Engine::default();
        assert_eq!(run(&mut r, "session.open", json!({"path": session}))["missing"], json!([]));
        assert_eq!(location(&r.session().sources[0]), Ok(path.as_path()));
        assert_eq!(render(&r), render(&e));
    }
    // Importing the same file still copies it.
    run(&mut e, "file.import_audio", json!({"path": path}));
    run(&mut e, "session.save", json!({}));
    assert_eq!(audio_folders(&["A"]), 1);
    assert_eq!(fs::read(path).unwrap(), bytes);
}

/// The names of what is in a Media Folder, without the file that coordinates writers there.
fn recordings(folder: &Path) -> Vec<String> {
    let names = fs::read_dir(folder).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap());
    names.filter(|n| !n.ends_with(".lock")).collect()
}

/// Audio at another rate, imported into a Media Folder: an identified copy the session plays from
/// there, finds again after it moves, and never copies.
#[test]
fn audio_imported_into_a_media_folder_is_a_recording_of_its_own_there() {
    let (_tmp, dir) = scratch();
    let (stage, archive) = (folder(&dir, "Stage"), folder(&dir, "Archive"));
    let original = dir.join("Room tone.wav");
    let audio = AudioBuffer { sample_rate: 24_000, channels: vec![vec![0.25; 2400], vec![-0.5; 2400]] };
    let mut bwf = BwfInfo::default().with_umid(BwfUmid::from_material_uuid([7; 16]));
    bwf.time_reference = 24_000;
    let bytes = encode(&audio, &EncodeOptions::default().with_bwf(bwf)).unwrap();
    fs::write(&original, &bytes).unwrap();
    let session = dir.join("mix.scraft");

    let mut e = engine(&dir, &[&stage, &archive]);
    for _ in 0..2 {
        run(&mut e, "file.import_audio", json!({"path": original, "media_folder": stage}));
    }
    let [first, second] = e.session().sources.as_slice() else { panic!("two sources") };
    assert_ne!(first.media_identity, second.media_identity, "each import is a recording of its own");
    assert_eq!((first.name.as_str(), first.frames, first.channels, first.time_reference), ("Room tone", 4800, 2, 48_000));
    let path = location(first).unwrap().to_owned();
    assert_eq!(path.parent(), Some(stage.as_path()));
    assert_eq!(recordings(&stage).len(), 2);
    let copy = craft_audio::decode(&fs::read(&path).unwrap(), None).unwrap().1;
    assert_eq!(copy, e.session().pool.get(first.id).unwrap().buffer, "what is heard is what the file holds");
    let expected = render(&e);
    run(&mut e, "session.save", json!({"path": session}));
    assert!(!dir.join("Audio Files").exists());
    assert_eq!(fs::read(&original).unwrap(), bytes);

    let moved = archive.join("renamed.wav");
    fs::rename(&path, &moved).unwrap();
    let mut e = engine(&dir, &[&stage, &archive]);
    run(&mut e, "media.refresh", json!({}));
    assert_eq!(run(&mut e, "session.open", json!({"path": session}))["missing"], json!([]));
    assert_eq!(location(&e.session().sources[0]), Ok(moved.as_path()));
    assert_eq!(render(&e), expected);
}

#[test]
fn an_import_into_a_media_folder_that_fails_leaves_nothing_there() {
    let (_tmp, dir) = scratch();
    let media = folder(&dir, "Media");
    let (good, bad) = (dir.join("good.wav"), dir.join("bad.wav"));
    fs::write(&good, wave(None, 0.25)).unwrap();
    fs::write(&bad, b"not audio").unwrap();
    let mut e = engine(&dir, &[&media]);
    let track = run(&mut e, "track.new", json!({"kind": "aux"}));
    let aux = e.session().tracks.iter().find(|t| t.kind != soundcraft_model::TrackKind::Audio).unwrap_or_else(|| panic!("{track}")).id;
    let before = e.session_arc();
    for params in [
        json!({"paths": [good, bad], "media_folder": media}),
        json!({"path": good, "media_folder": media, "track": aux}),
        json!({"path": good, "media_folder": media, "link": true}),
        json!({"path": good, "media_folder": dir}),
        json!({"path": good, "media_folder": true}),
    ] {
        assert!(e.execute("file.import_audio", &params).is_err(), "{params}");
        assert_eq!(recordings(&media), Vec::<String>::new(), "{params}");
        assert_eq!(*e.session_arc(), *before, "{params}");
    }
    // Audio the app prepared off the UI thread, and then didn't place.
    let prepared =
        soundcraft_engine::io::decode_into(good.to_str().unwrap(), 48_000, soundcraft_engine::SrcQuality::Better, u64::MAX, &e.media_catalog, &media)
            .unwrap();
    e.offer_import(prepared);
    e.drop_offered_imports();
    assert_eq!(recordings(&media), Vec::<String>::new());
    // A folder that isn't connected is refused, not made.
    fs::remove_dir_all(&media).unwrap();
    assert!(e.execute("file.import_audio", &json!({"path": good, "media_folder": media})).is_err());
    assert!(!media.exists());
}

/// An engine that records into Media Folder `media`, and a record-enabled mono track in it.
fn recording_into(dir: &Path, media: &Path) -> (Engine, TrackId) {
    let mut e = engine(dir, &[]);
    run(&mut e, "media.configure", json!({"enabled": true, "folders": [media], "record_to": media}));
    let track = run(&mut e, "track.new", json!({"name": "Boom 1.5", "format": "mono"}))["tracks"][0].as_u64().unwrap();
    run(&mut e, "mix.record_arm", json!({"tracks": [track], "value": true}));
    (e, TrackId(track))
}

/// The files the recorder writes into the Media Folder for a take of `parts` files, and its plan.
fn recorded(e: &Engine, dir: &Path, rate: u32, parts: &[&[f32]]) -> (Recording, Vec<(TrackId, PathBuf)>) {
    let media = io::record_folder(e).unwrap().unwrap();
    let (track, _, path) = io::plan_takes(e, dir, 1).unwrap().remove(0);
    let first = io::take_into(&media, &path);
    let files = (1..).zip(parts).map(|(n, audio)| {
        let path = if n == 1 { first.clone() } else { io::take_part(&first, n) };
        let mut bytes = io::take_header(&path, rate, 1, audio.len() as u64).unwrap();
        bytes.extend(audio.iter().flat_map(|v| v.to_le_bytes()));
        fs::write(&path, bytes).unwrap();
        (track, path)
    });
    let files = files.collect();
    (
        Recording {
            start: 120,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate,
            takes: vec![Take { track, path: first, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        },
        files,
    )
}

fn ramp(from: usize, frames: usize) -> Vec<f32> {
    (from..from + frames).map(|n| (n % 300) as f32 / 300.0 - 0.5).collect()
}

/// A take of several files, recorded into a Media Folder: each file is a recording found again
/// after it moves, and the session is heard as it was recorded.
#[test]
fn a_take_recorded_into_a_media_folder_plays_from_there() {
    for rate in [48_000, 44_100] {
        let (_tmp, dir) = scratch();
        let (media, archive) = (folder(&dir, "Stage"), folder(&dir, "Archive"));
        let (mut e, track) = recording_into(&dir, &media);
        let (plan, files) = recorded(&e, &dir, rate, &[&ramp(0, 1000), &ramp(1000, 1000), &ramp(2000, 300)]);
        assert_eq!(run(&mut e, "media.refresh", json!({}))["files"], json!([]), "a take isn't listed before it is whole");
        assert_eq!(io::place_recording(&mut e, &plan, files).clips.len(), 3);
        let sources = e.session().sources.clone();
        for (n, src) in sources.iter().enumerate() {
            assert_eq!(location(src).unwrap().parent(), Some(media.as_path()));
            assert!(src.media_identity.is_some() && sources[..n].iter().all(|s| s.media_identity != src.media_identity));
        }
        assert_eq!(recordings(&media).len(), 3);
        assert!(recordings(&media).iter().all(|name| !name.starts_with('.')));
        let clips = e.session().track(track).unwrap().clips().to_vec();
        assert_eq!(clips.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Boom 1.5_01", "Boom 1.5_01-2", "Boom 1.5_01-3"]);
        assert_eq!((clips[0].start, clips[1].start, clips[2].start), (120, clips[0].end(), clips[1].end()));
        let expected = render(&e);
        assert!(expected[0].iter().any(|v| v.abs() > 0.1));
        let session = dir.join("mix.scraft");
        run(&mut e, "session.save", json!({"path": session}));
        assert!(!dir.join("Audio Files").exists());

        for (n, src) in sources.iter().enumerate() {
            fs::rename(&src.path, archive.join(format!("{n}.wav"))).unwrap();
        }
        let mut e = engine(&dir, &[&media, &archive]);
        run(&mut e, "media.refresh", json!({}));
        assert_eq!(run(&mut e, "session.open", json!({"path": session}))["missing"], json!([]), "{rate} Hz");
        assert_eq!(location(&e.session().sources[2]), Ok(archive.join("2.wav").as_path()));
        assert_eq!(render(&e), expected, "{rate} Hz");
    }
}

/// A loop recording into a Media Folder: the recorded file and each numbered take are recordings
/// there, found again after they move, and placing the same recording again adds none.
#[test]
fn a_loop_take_recorded_into_a_media_folder_plays_from_there() {
    let (_tmp, dir) = scratch();
    let (media, archive) = (folder(&dir, "Stage"), folder(&dir, "Archive"));
    let (mut e, _) = recording_into(&dir, &media);
    let (mut plan, files) = recorded(&e, &dir, 48_000, &[&ramp(0, 2_300)]);
    plan.pass = Some(1_000);
    let placed = io::place_recording(&mut e, &plan, files.clone());
    assert_eq!((placed.clips.len(), placed.loop_takes, placed.write_errors.len()), (1, 2, 0), "{placed:?}");
    let sources = e.session().sources.clone();
    assert_eq!(sources.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Boom 1.5_01-01", "Boom 1.5_01-02", "Boom 1.5_01"]);
    for (n, src) in sources.iter().enumerate() {
        assert_eq!(location(src).unwrap().parent(), Some(media.as_path()));
        assert!(src.media_identity.is_some() && sources[..n].iter().all(|s| s.media_identity != src.media_identity));
    }
    assert_eq!(recordings(&media).len(), 3);

    // Recovery places a recording again from the same files.
    let (mut again, _) = recording_into(&dir, &media);
    let placed = io::place_recording(&mut again, &plan, files);
    assert_eq!((placed.loop_takes, placed.write_errors.len()), (2, 0), "{placed:?}");
    assert_eq!(recordings(&media).len(), 3, "{:?}", recordings(&media));

    let expected = render(&e);
    assert!(expected[0].iter().any(|v| v.abs() > 0.1));
    let session = dir.join("mix.scraft");
    run(&mut e, "session.save", json!({"path": session}));
    assert!(!dir.join("Audio Files").exists());
    for (n, src) in sources.iter().enumerate() {
        fs::rename(&src.path, archive.join(format!("{n}.wav"))).unwrap();
    }
    let mut e = engine(&dir, &[&media, &archive]);
    run(&mut e, "media.refresh", json!({}));
    assert_eq!(run(&mut e, "session.open", json!({"path": session}))["missing"], json!([]));
    assert_eq!(render(&e), expected);
}

#[test]
fn a_take_its_media_folder_refuses_is_kept_with_the_session() {
    let (_tmp, dir) = scratch();
    let media = folder(&dir, "Stage");
    let (mut e, _) = recording_into(&dir, &media);
    let audio = ramp(0, 1000);
    let (plan, files) = recorded(&e, &dir, 48_000, &[&audio]);
    let mut bytes = fs::read(&files[0].1).unwrap();
    bytes.push(0);
    fs::write(&files[0].1, &bytes).unwrap();
    assert_eq!(io::place_recording(&mut e, &plan, files.clone()).clips.len(), 1);
    assert_eq!(fs::read(&files[0].1).unwrap(), bytes);
    let expected = render(&e);
    let session = dir.join("mix.scraft");
    run(&mut e, "session.save", json!({"path": session}));
    fs::remove_dir_all(&media).unwrap();
    assert!(io::record_folder(&e).is_err(), "nothing is recorded anywhere else while the folder is away");
    let mut e = engine(&dir, &[]);
    assert_eq!(run(&mut e, "session.open", json!({"path": session}))["missing"], json!([]));
    assert_eq!(render(&e), expected);
}

/// A take whose only header is the one it started with, of 0 frames, because the take writer hit a bug within its first
/// second: Stop brings it up to date, and the take plays from its Media Folder like any other.
#[test]
fn a_take_with_only_its_first_header_is_published_at_stop() {
    let (_tmp, dir) = scratch();
    let media = folder(&dir, "Stage");
    let (mut e, _) = recording_into(&dir, &media);
    let (plan, files) = recorded(&e, &dir, 48_000, &[&ramp(0, 1000)]);
    let mut bytes = fs::read(&files[0].1).unwrap();
    let first = io::take_header(&files[0].1, 48_000, 1, 0).unwrap();
    bytes[..first.len()].copy_from_slice(&first);
    fs::write(&files[0].1, bytes).unwrap();
    assert_eq!(io::finish_recording(&mut e, &plan, files).clips.len(), 1);
    let src = &e.session().sources[0];
    assert_eq!((location(src).unwrap().parent(), src.frames), (Some(media.as_path()), 1000));
    assert!(recordings(&media).iter().all(|name| !name.starts_with('.')), "{:?}", recordings(&media));
}

/// A take that can't be read back, here because an agent may read another folder only, is reported once, though it has
/// another name in its Media Folder by the time it is placed.
#[test]
fn a_take_that_cant_be_read_in_its_media_folder_is_reported_once() {
    let (_tmp, dir) = scratch();
    let (media, readable) = (folder(&dir, "Stage"), folder(&dir, "Agent"));
    let (mut e, _) = recording_into(&dir, &media);
    let (plan, files) = recorded(&e, &dir, 48_000, &[&ramp(0, 1000)]);
    let roots = AutomationRoots::new(&[&readable], &[]).unwrap();
    let placed = confine(roots.as_ref(), || io::finish_recording(&mut e, &plan, files));
    assert_eq!((placed.clips.len(), placed.load_errors.len()), (0, 1), "{placed:?}");
    assert!(recordings(&media).iter().all(|name| !name.starts_with('.')), "{:?}", recordings(&media));
}

/// A crash while recording into a Media Folder, or as the take was being placed.
#[test]
fn a_take_recorded_into_a_media_folder_is_recovered_after_a_crash() {
    recover_media_take(false);
}

#[test]
fn a_crash_between_publishing_take_parts_preserves_both_recordings() {
    recover_media_take(true);
}

fn recover_media_take(publish_first: bool) {
    let (_tmp, dir) = scratch();
    let (media, root) = (folder(&dir, "Stage"), dir.join("Autosave"));
    let (e, track) = recording_into(&dir, &media);
    let (plan, files) = recorded(&e, &dir, 48_000, &[&ramp(0, 1000), &ramp(1000, 10)]);
    // The last second isn't in the header yet, and its last frame isn't whole.
    let mut bytes = fs::read(&files[1].1).unwrap();
    bytes.extend(ramp(1010, 500).iter().flat_map(|v| v.to_le_bytes()));
    bytes.push(1);
    fs::write(&files[1].1, &bytes).unwrap();
    Autosaver::new(root.clone()).write(e.session_arc(), None, Some(plan));
    let left = autosave::leftovers(&root).remove(0);

    // Only a Media Folder of this computer is written to, whatever the plan says.
    let mut elsewhere = Engine::default();
    let (missing, keep) = autosave::recover_with_status(&mut elsewhere, &left).unwrap();
    assert_eq!(missing.len(), 1);
    assert_eq!(fs::read(&files[1].1).unwrap(), bytes);
    assert_eq!(keep, Some(PlanKept::CatalogOff), "it can be recovered once the folder is there");

    // The mount point still exists but the drive and its captures are missing.
    let away = dir.join("unmounted");
    fs::rename(&media, &away).unwrap();
    fs::create_dir(&media).unwrap();
    let mut offline = engine(&dir, &[&media]);
    let (missing, keep) = autosave::recover_with_status(&mut offline, &left).unwrap();
    assert_eq!(missing.len(), 1);
    assert_eq!(keep, Some(PlanKept::Away));
    fs::remove_dir(&media).unwrap();
    fs::rename(&away, &media).unwrap();

    if publish_first {
        let first = craft_media_catalog::ManagedWave::from_capture(&files[0].1).unwrap();
        first.publish_capture(&media).unwrap();
        assert!(!files[0].1.exists() && files[1].1.exists());
    }
    let mut previous = None;
    for attempt in 0..2 {
        let mut e = engine(&dir, &[&media]);
        assert_eq!(autosave::recover_with_status(&mut e, &left).unwrap(), (Vec::<String>::new(), None));
        let heard: Vec<f32> = e.session().sources.iter().flat_map(|s| e.session().pool.get(s.id).unwrap().buffer.channels[0].clone()).collect();
        assert_eq!(heard, ramp(0, 1510));
        let ids = |e: &Engine| e.session().sources.iter().map(|s| s.media_identity.clone().unwrap()).collect::<Vec<_>>();
        let identities = ids(&e);
        assert_eq!(identities.len(), 2);
        assert_ne!(identities[0], identities[1]);
        if let Some(before) = previous.replace(identities.clone()) {
            assert_eq!(before, identities);
        }
        assert_eq!(e.session().track(track).unwrap().clips()[0].start, 120);
        let saved = json!({"path": dir.join(format!("recovered-{attempt}.scraft"))});
        run(&mut e, "session.save", saved.clone());
        assert!(autosave::leftovers(&root).is_empty(), "a saved recording should not prompt again");
        let mut fresh = engine(&dir, &[&media]);
        run(&mut fresh, "session.open", saved);
        assert_eq!(ids(&fresh), identities);
        let reopened: Vec<f32> =
            fresh.session().sources.iter().flat_map(|s| fresh.session().pool.get(s.id).unwrap().buffer.channels[0].clone()).collect();
        assert_eq!(reopened, heard);
        assert!(recordings(&media).iter().all(|name| !name.starts_with('.')));
    }
}

/// A take file deleted from a connected Media Folder is reported, but nothing later finds it, so
/// the plan isn't kept.
#[test]
fn a_take_deleted_from_a_connected_media_folder_does_not_keep_the_plan() {
    let (_tmp, dir) = scratch();
    let (media, root) = (folder(&dir, "Stage"), dir.join("Autosave"));
    let (e, _) = recording_into(&dir, &media);
    let (plan, files) = recorded(&e, &dir, 48_000, &[&ramp(0, 1000)]);
    Autosaver::new(root.clone()).write(e.session_arc(), None, Some(plan));
    let left = autosave::leftovers(&root).remove(0);
    fs::remove_file(&files[0].1).unwrap();
    fs::write(media.join("other.wav"), wave(Some([7; 16]), 0.25)).unwrap();

    let mut e = engine(&dir, &[&media]);
    let (missing, keep) = autosave::recover_with_status(&mut e, &left).unwrap();
    assert_eq!(missing.len(), 1);
    assert!(keep.is_none(), "{missing:?}");
}

/// A take in a folder that is there but isn't in the Media Folders list keeps its plan, and says
/// the folder has to be added back, not reconnected.
#[test]
fn a_take_in_a_folder_not_in_the_media_folders_list_says_so() {
    let (_tmp, dir) = scratch();
    let (media, other, root) = (folder(&dir, "Stage"), folder(&dir, "Other"), dir.join("Autosave"));
    let (e, _) = recording_into(&dir, &media);
    let (plan, files) = recorded(&e, &dir, 48_000, &[&ramp(0, 1000)]);
    Autosaver::new(root.clone()).write(e.session_arc(), None, Some(plan));
    let left = autosave::leftovers(&root).remove(0);

    let mut e = engine(&dir, &[&other]);
    let (missing, keep) = autosave::recover_with_status(&mut e, &left).unwrap();
    assert_eq!(missing.len(), 1);
    assert_eq!(keep, Some(PlanKept::NotListed));
    assert!(files[0].1.exists(), "the take is left where it is");
}

/// A take that is there in a connected, listed Media Folder but can't be repaired (cut short
/// before its header was whole) never will: it is reported, left alone, and the plan isn't kept.
#[test]
fn a_damaged_take_in_a_connected_media_folder_does_not_keep_the_plan() {
    let (_tmp, dir) = scratch();
    let (media, root) = (folder(&dir, "Stage"), dir.join("Autosave"));
    let (e, _) = recording_into(&dir, &media);
    let (plan, files) = recorded(&e, &dir, 48_000, &[&ramp(0, 1000)]);
    Autosaver::new(root.clone()).write(e.session_arc(), None, Some(plan));
    let left = autosave::leftovers(&root).remove(0);
    let bytes = fs::read(&files[0].1).unwrap()[..20].to_vec();
    fs::write(&files[0].1, &bytes).unwrap();

    let mut e = engine(&dir, &[&media]);
    let (missing, keep) = autosave::recover_with_status(&mut e, &left).unwrap();
    assert_eq!(missing.len(), 1);
    assert!(keep.is_none(), "{missing:?}");
    assert_eq!(fs::read(&files[0].1).unwrap(), bytes, "the file is left as it is");
}

/// An engine that recorded into Media Folder `media` on a drive mounted there, now that the drive
/// is away and an ordinary folder is at its path (what an unmount can leave behind). A test can't
/// mount a drive, so what SoundCraft remembered of it is put in by hand.
fn drive_left_folder(dir: &Path, media: &Path) -> Engine {
    let (mut e, _) = recording_into(dir, media);
    e.media_catalog.mounts.insert(media.to_owned(), media.to_owned());
    e
}

/// A take or an import copy put there would be on the system disk, and hidden once the drive is
/// mounted over it.
#[test]
fn nothing_goes_into_the_folder_a_drive_that_is_away_left_behind() {
    let (_tmp, dir) = scratch();
    let media = folder(&dir, "Stage");
    let good = dir.join("good.wav");
    fs::write(&good, wave(None, 0.25)).unwrap();
    let mut e = drive_left_folder(&dir, &media);
    let settings = json!({"enabled": true, "folders": [media], "record_to": media});
    // Setting the same folders again doesn't make the folder left behind the Media Folder.
    for again in [false, true] {
        if again {
            run(&mut e, "media.configure", settings.clone());
        }
        let refused = io::record_folder(&e).unwrap_err().to_string();
        assert!(refused.contains(&media.display().to_string()), "{refused}");
        assert!(e.execute("file.import_audio", &json!({"path": good, "media_folder": media})).is_err());
        assert!(io::decode_into(good.to_str().unwrap(), 48_000, soundcraft_engine::SrcQuality::Better, u64::MAX, &e.media_catalog, &media).is_err());
        assert!(fs::read_dir(&media).unwrap().next().is_none());
        assert_eq!(run(&mut e, "media.refresh", json!({}))["offline_folders"], json!([media]));
    }
    // Someone who does want the folder that is there now removes it and adds it again, or says so
    // in one go. Settings that are refused change nothing.
    let mut now = settings.clone();
    now["forget_drives"] = json!([media]);
    let mut refused = now.clone();
    refused["preferred"] = json!(dir.join("elsewhere"));
    let before = e.media_catalog.clone();
    assert!(e.execute("media.configure", &refused).is_err());
    assert_eq!(e.media_catalog, before);
    let mut other = drive_left_folder(&folder(&dir, "Other"), &media);
    run(&mut other, "media.configure", now);
    assert_eq!(io::record_folder(&other).unwrap(), Some(media.clone()));
    run(&mut e, "media.configure", json!({"enabled": true, "folders": []}));
    run(&mut e, "media.configure", settings);
    assert_eq!(io::record_folder(&e).unwrap(), Some(media));
}

/// A folder inside the one a drive left behind is part of it, also when it is added as a Media Folder
/// of its own while the drive is away.
#[test]
fn a_media_folder_added_inside_one_whose_drive_is_away_is_away_too() {
    let (_tmp, dir) = scratch();
    let media = folder(&dir, "Stage");
    let inside = folder(&media, "Takes");
    fs::write(inside.join("take.mxf"), mxf("boom", 1)).unwrap();
    let mut e = drive_left_folder(&dir, &media);
    let settings = json!({"enabled": true, "folders": [media, inside], "record_to": inside});
    run(&mut e, "media.configure", settings.clone());
    let refused = io::record_folder(&e).unwrap_err().to_string();
    assert!(refused.contains(&format!("{}. Its drive is away", media.display())), "it names the folder to add again: {refused}");
    let found = run(&mut e, "media.refresh", json!({}));
    assert_eq!((&found["files"], &found["offline_folders"]), (&json!([]), &json!([media, inside])));
    // Using the outer folder as it is now takes the inner one along.
    let mut now = settings;
    now["forget_drives"] = json!([media]);
    run(&mut e, "media.configure", now);
    assert_eq!(io::record_folder(&e).unwrap(), Some(inside));
    assert_eq!(run(&mut e, "media.refresh", json!({}))["files"].as_array().unwrap().len(), 1);
}

/// The outer folder was added by a path through a link and the inner one by where it really is, so
/// their names don't show that one is inside the other.
#[test]
fn a_media_folder_inside_one_added_through_a_link_is_away_with_its_drive() {
    let (_tmp, dir) = scratch();
    let real = folder(&dir, "Volumes");
    let inside = folder(&folder(&real, "Stage"), "Takes");
    let link = dir.join("Linked");
    #[cfg(windows)]
    let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&real).output().is_ok_and(|o| o.status.success());
    #[cfg(not(windows))]
    let made = std::os::unix::fs::symlink(&real, &link).is_ok();
    assert!(made, "the link to the folder");
    let outer = link.join("Stage");
    let mut e = engine(&dir, &[]);
    e.media_catalog.mounts.insert(outer.clone(), fs::canonicalize(&outer).unwrap());
    let settings = json!({"enabled": true, "folders": [outer, inside], "record_to": inside});
    run(&mut e, "media.configure", settings.clone());
    let refused = io::record_folder(&e).unwrap_err().to_string();
    assert!(refused.contains(&format!("{}. Its drive is away", outer.display())), "it names the folder to add again: {refused}");
    let found = run(&mut e, "media.refresh", json!({}));
    assert_eq!(found["offline_folders"], json!([outer, inside]));
    let mut now = settings;
    now["forget_drives"] = json!([outer]);
    run(&mut e, "media.configure", now);
    assert_eq!(io::record_folder(&e).unwrap(), Some(inside));
}

/// A copy of the recording in the folder the drive left behind isn't the one on the drive: it is
/// not listed and doesn't bring the recording back, also when a Media Folder around it is searched.
/// The drive itself does.
#[test]
fn a_recording_is_not_taken_from_the_folder_a_drive_that_is_away_left_behind() {
    for around in [false, true] {
        let (_tmp, dir) = scratch();
        let volumes = folder(&dir, "Volumes");
        let media = folder(&volumes, "Stage");
        let take = media.join("take.mxf");
        fs::write(&take, mxf("boom", 1)).unwrap();
        let folders = if around { vec![&volumes, &media] } else { vec![&media] };
        let session = dir.join("mix.scraft");
        let mut e = engine(&dir, &folders);
        run(&mut e, "media.refresh", json!({}));
        link(&mut e, &take);
        run(&mut e, "session.save", json!({"path": session}));

        let drive = dir.join("drive");
        fs::rename(&media, &drive).unwrap();
        fs::create_dir(&media).unwrap();
        fs::copy(drive.join("take.mxf"), &take).unwrap();
        fs::write(media.join("other.mxf"), mxf("lav", 1)).unwrap();
        let mut e = engine(&dir, &folders);
        // A test can't mount a drive: what SoundCraft remembered of it is put in by hand.
        e.media_catalog.mounts.insert(media.clone(), media.clone());
        run(&mut e, "session.open", json!({"path": session}));
        assert!(!online(&e), "opened from the folder left behind");
        let found = run(&mut e, "media.refresh", json!({}));
        assert_eq!((&found["files"], &found["brought_online"]), (&json!([]), &json!([])));
        assert_eq!(found["offline_folders"], json!([media]));
        assert!(!online(&e));

        fs::remove_dir_all(&media).unwrap();
        fs::rename(&drive, &media).unwrap();
        e.media_catalog.mounts.clear();
        let found = run(&mut e, "media.refresh", json!({}));
        assert_eq!(found["files"].as_array().unwrap().len(), 1);
        assert!(online(&e), "the drive is back");
    }
}

/// An import can leave a recording unverified, with only the path the other program named. Other audio
/// at that path makes a copy found elsewhere doubtful, but not when a drive that is away left it there.
#[test]
fn what_an_away_drive_left_behind_does_not_dispute_a_connected_copy() {
    let (_tmp, dir) = scratch();
    let (media, other) = (folder(&dir, "Stage"), folder(&dir, "Archive"));
    let (take, copy) = (media.join("take.mxf"), other.join("copy.mxf"));
    fs::write(&take, mxf("boom", 1)).unwrap();
    let session = dir.join("mix.scraft");
    let mut e = engine(&dir, &[&media, &other]);
    run(&mut e, "media.refresh", json!({}));
    link(&mut e, &take);
    let expected = render(&e);
    e.session_mut().sources[0].reference.digest = None;
    run(&mut e, "session.save", json!({"path": session}));
    fs::rename(&take, &copy).unwrap();
    fs::write(&take, mxf("boom", -1)).unwrap();

    let mut connected = engine(&dir, &[&media, &other]);
    let missing = run(&mut connected, "session.open", json!({"path": session}))["missing"].to_string();
    assert!(missing.contains("conflict") && !online(&connected), "{missing}");

    let mut away = engine(&dir, &[&media, &other]);
    // A test can't mount a drive: what SoundCraft remembered of it is put in by hand.
    away.media_catalog.mounts.insert(media.clone(), media.clone());
    assert_eq!(run(&mut away, "session.open", json!({"path": session}))["missing"], json!([]));
    assert_eq!(location(&away.session().sources[0]), Ok(copy.as_path()));
    assert_eq!(render(&away), expected);
}

/// The folder a drive left behind can hold files (a desktop's own, say): the take isn't there
/// because the drive is away, not because it was deleted, so its plan is kept.
#[test]
fn a_take_on_a_drive_that_left_a_folder_with_files_keeps_its_plan() {
    let (_tmp, dir) = scratch();
    let (media, root) = (folder(&dir, "Stage"), dir.join("Autosave"));
    let (e, _) = recording_into(&dir, &media);
    let (plan, _) = recorded(&e, &dir, 48_000, &[&ramp(0, 1000)]);
    Autosaver::new(root.clone()).write(e.session_arc(), None, Some(plan));
    let left = autosave::leftovers(&root).remove(0);
    let drive = dir.join("drive");
    fs::rename(&media, &drive).unwrap();
    fs::create_dir(&media).unwrap();
    fs::write(media.join("desktop.ini"), b"left behind").unwrap();

    let mut e = drive_left_folder(&dir, &media);
    let (missing, keep) = autosave::recover_with_status(&mut e, &left).unwrap();
    assert_eq!((missing.len(), keep), (1, Some(PlanKept::Away)));

    fs::remove_dir_all(&media).unwrap();
    fs::rename(&drive, &media).unwrap();
    let mut e = engine(&dir, &[&media]);
    assert_eq!(autosave::recover_with_status(&mut e, &left).unwrap(), (Vec::<String>::new(), None));
}

/// `/dev` is a mounted file system of its own on the Unix systems SoundCraft runs on.
#[cfg(unix)]
#[test]
fn a_media_folder_on_a_mounted_drive_is_remembered_and_connected() {
    let (_tmp, dir) = scratch();
    let (drive, local) = (PathBuf::from("/dev"), folder(&dir, "Local"));
    let mut e = Engine::default();
    let settings = json!({"enabled": true, "folders": [drive, local], "record_to": drive});
    let set = run(&mut e, "media.configure", settings.clone());
    assert_eq!(e.media_catalog.mounts.get(&drive), Some(&drive));
    assert!(set.get("mounts").is_none(), "a caller isn't told where drives are mounted: {set}");
    assert_eq!(io::record_folder(&e).unwrap(), Some(drive.clone()));
    // What a caller says about drives is not believed.
    let mut forged = settings;
    forged["mounts"] = json!({local.to_str().unwrap(): local});
    forged["record_to"] = json!(local);
    run(&mut e, "media.configure", forged);
    assert_eq!(io::record_folder(&e).unwrap(), Some(local));
}

#[test]
fn a_search_that_ends_after_the_session_changed_touches_only_what_is_still_missing() {
    let (_tmp, dir) = scratch();
    let media = folder(&dir, "Media");
    let path = media.join("take.wav");
    fs::write(&path, wave(Some([7; 16]), 0.25)).unwrap();
    let session = dir.join("mix.scraft");
    let mut e = engine(&dir, &[&media]);
    link(&mut e, &path);
    run(&mut e, "session.save", json!({"path": session}));
    let hidden = dir.join("hidden.wav");
    fs::rename(&path, &hidden).unwrap();
    run(&mut e, "session.open", json!({"path": session}));
    fs::rename(&hidden, &path).unwrap();
    let search = Refresh::new(&e).unwrap();
    let cancelled = Refresh::new(&e).unwrap().run(|| true);
    assert!(cancelled.is_err());
    let found = search.run(|| false).unwrap();

    // Another session, in which the same id is another recording.
    let mut other = engine(&dir, &[&media]);
    run(&mut other, "track.new", json!({}));
    assert!(found.apply(&mut other).is_empty());
    assert_eq!(found.apply(&mut e).len(), 1);
    assert!(found.apply(&mut e).is_empty(), "it is online already");
}

#[test]
fn recovered_media_remains_online_after_rolling_back_a_merged_zoom_cancel() {
    let (_tmp, dir) = scratch();
    let media = folder(&dir, "Media");
    let original = media.join("take.wav");
    fs::write(&original, wave(Some([7; 16]), 0.25)).unwrap();
    let session = dir.join("mix.scraft");
    let mut e = engine(&dir, &[&media]);
    link(&mut e, &original);
    run(&mut e, "session.save", json!({"path": session}));
    let hidden = dir.join("hidden.wav");
    fs::rename(&original, &hidden).unwrap();
    run(&mut e, "session.open", json!({"path": session}));
    assert!(!online(&e));

    let track = e.session().tracks[0].id;
    let original_height = e.session().track(track).unwrap().height;
    run(&mut e, "mix.pan", json!({"track": track.0, "pan": 0.5}));
    run(&mut e, "edit.select", json!({"tracks": [track.0], "start": 0, "end": 3000}));
    run(&mut e, "view.zoom_toggle", json!({"height_px": 400.0}));
    e.execute_merged("mix.volume", &json!({"track": track.0, "db": -2.0}), "fader").unwrap();
    e.execute_merged("view.zoom_toggle_cancel", &json!({}), "fader").unwrap();
    assert_ne!(e.session().track(track).unwrap().height, original_height);

    let recovered = media.join("recovered.wav");
    fs::rename(&hidden, &recovered).unwrap();
    let found = Refresh::new(&e).unwrap().run(|| false).unwrap();
    assert_eq!(found.apply(&mut e).len(), 1);
    assert!(online(&e));

    assert!(e.cancel_merge("fader"));
    assert_eq!(e.session().track(track).unwrap().height, original_height);
    assert!(online(&e), "rolling back the gesture must keep the recording online");
    assert_eq!(location(&e.session().sources[0]), Ok(recovered.as_path()));
    assert!(e.undo());
    assert!(online(&e), "the earlier Undo snapshot must keep the recording online too");
}

#[test]
fn media_folders_are_checked_before_they_are_used() {
    let (_tmp, dir) = scratch();
    let mut e = Engine::default();
    assert!(e.execute("media.refresh", &json!({})).is_err(), "off until it is turned on");
    let file = dir.join("regular");
    fs::write(&file, b"not a folder").unwrap();
    let offline = dir.join("disconnected");
    run(&mut e, "media.configure", json!({"folders":[offline]}));
    assert!(e.execute("media.configure", &json!({"enabled":true,"folders":[dir,file]})).is_err());
    assert_eq!(e.media_catalog.folders, vec![offline]);
    for bad in [
        json!({"enabled": true, "folders": ["relative"]}),
        json!({"enabled": true, "folders": [dir], "preferred": dir.join("elsewhere")}),
        json!({"enabled": true, "folders": [dir], "record_to": dir.join("elsewhere")}),
    ] {
        assert!(e.execute("media.configure", &bad).is_err(), "{bad}");
        assert!(!e.media_catalog.enabled);
    }
}

#[test]
fn refresh_shares_equivalent_sources_and_restores_cleared_audio_on_undo() {
    let (_tmp, dir) = scratch();
    let media = folder(&dir, "Media");
    let path = media.join("take.wav");
    let bytes = wave(Some([3; 16]), 0.25);
    fs::write(&path, &bytes).unwrap();
    let mut e = engine(&dir, &[&media]);
    link(&mut e, &path);
    link(&mut e, &path);
    let session = dir.join("Song.scraft");
    run(&mut e, "session.save", json!({"path":session}));
    fs::remove_file(&path).unwrap();
    run(&mut e, "session.open", json!({"path":session}));
    assert!(!online(&e));
    fs::write(&path, &bytes).unwrap();
    let result = Refresh::new(&e).unwrap().run(|| false).unwrap();
    let ids: Vec<_> = e.session().sources.iter().map(|s| s.id).collect();
    run(&mut e, "clip.clear", json!({"sources":ids,"with_clips":true}));
    assert!(result.apply(&mut e).is_empty());
    assert!(e.session().sources.is_empty());
    run(&mut e, "edit.undo", json!({}));
    assert!(online(&e));
    let pool = &e.session().pool;
    assert!(std::sync::Arc::ptr_eq(pool.get(ids[0]).unwrap(), pool.get(ids[1]).unwrap()));
    assert!(!e.is_dirty());
}

#[test]
fn a_worker_keeps_the_callers_folder_scope() {
    use soundcraft_engine::file_access::{AutomationRoots, confine};
    let (_tmp, dir) = scratch();
    let media = folder(&dir, "Media");
    fs::write(media.join("take.wav"), wave(Some([1; 16]), 0.25)).unwrap();
    let mut e = engine(&dir, &[&media]);
    run(&mut e, "media.configure", json!({"enabled":true,"folders":[media],"record_to":media}));
    let roots = AutomationRoots::new(&[&media], &[]).unwrap().unwrap();
    confine(Some(&roots), || {
        assert!(soundcraft_engine::io::record_folder(&e).is_err());
        run(&mut e, "media.refresh", json!({}));
    });
    let refresh = confine(Some(&roots), || Refresh::new(&e)).unwrap();
    let result = std::thread::spawn(move || refresh.run(|| false)).join().unwrap().unwrap();
    assert_eq!(result.files.len(), 1);
    assert!(!dir.join("index.sqlite").exists(), "confined scans use an in-memory index");
}

#[cfg(unix)]
#[test]
fn linking_refuses_a_path_that_would_reopen_a_different_file() {
    let (_tmp, dir) = scratch();
    let selected = dir.join(r"audio\take.wav");
    fs::write(&selected, wave(None, 0.5)).unwrap();
    fs::write(folder(&dir, "audio").join("take.wav"), wave(None, -0.5)).unwrap();
    let mut e = Engine::default();
    assert!(e.execute("file.import_audio", &json!({"path":selected,"link":true})).is_err());
    assert!(e.session().sources.is_empty());
}

/// A Media Folder whose path a session would read as another one: nothing imported is left
/// there, and a take recorded there is kept with the session instead of linked.
#[cfg(unix)]
#[test]
fn a_media_folder_path_a_session_cant_keep_is_not_linked() {
    let (_tmp, dir) = scratch();
    let media = folder(&dir, r"Stage\Two");
    let good = dir.join("good.wav");
    fs::write(&good, wave(None, 0.25)).unwrap();
    let mut e = engine(&dir, &[&media]);
    assert!(e.execute("file.import_audio", &json!({"path": good, "media_folder": media})).is_err());
    assert!(e.session().sources.is_empty() && recordings(&media).is_empty());

    let (mut e, _) = recording_into(&dir, &media);
    let audio = ramp(0, 1000);
    let (plan, files) = recorded(&e, &dir, 48_000, &[&audio]);
    assert_eq!(io::place_recording(&mut e, &plan, files).clips.len(), 1);
    let src = &e.session().sources[0];
    assert!(src.unsaved && !src.reference.external, "{src:?}");
    assert_eq!(e.session().pool.get(src.id).unwrap().buffer.channels[0], audio);
}

#[test]
fn save_as_from_a_relative_session_keeps_the_original_link() {
    let temp = tempfile::tempdir_in(".").unwrap();
    let old = Path::new(temp.path().file_name().unwrap()).join("Old");
    fs::create_dir(&old).unwrap();
    let take = old.join("take.wav");
    fs::write(&take, wave(None, 0.25)).unwrap();
    let mut e = Engine::default();
    link(&mut e, &take);
    e.session_mut().sources[0].path = "take.wav".into();
    e.session_mut().folder = Some(old.clone());
    let song = old.join("Mix.scraft");
    run(&mut e, "session.save", json!({"path":song}));
    run(&mut e, "session.open", json!({"path":song}));
    assert_eq!(e.session().sources[0].path, "take.wav");
    let new = temp.path().join("New/Mix.scraft");
    run(&mut e, "session.save", json!({"path":new}));
    run(&mut e, "session.open", json!({"path":new}));
    assert!(online(&e));
    assert_eq!(Path::new(&e.session().sources[0].path).canonicalize().unwrap(), take.canonicalize().unwrap());
}

#[test]
fn an_empty_identified_wave_cannot_place_a_clip() {
    let (_tmp, dir) = scratch();
    let media = folder(&dir, "Media");
    let path = media.join("empty.wav");
    let opts = EncodeOptions::default().with_bwf(BwfInfo::default().with_umid(BwfUmid::from_material_uuid([6; 16])));
    let bytes = encode(&AudioBuffer { sample_rate: 48000, channels: vec![vec![]] }, &opts).unwrap();
    fs::write(&path, bytes).unwrap();
    let mut e = engine(&dir, &[&media]);
    assert!(e.execute("file.import_audio", &json!({"path":path,"link":true})).is_err());
    assert!(e.session().sources.is_empty());
}

#[test]
fn deferred_import_uses_the_destination_rate_through_save_and_reopen() {
    let (_tmp, dir) = scratch();
    let media = folder(&dir, "Media");
    let file = media.join("take.wav");
    let donor = dir.join("Donor.scraft");
    let mix = dir.join("Mix.scraft");
    fs::write(&file, wave(Some([6; 16]), 0.25)).unwrap();
    let mut e = engine(&dir, &[&media]);
    link(&mut e, &file);
    run(&mut e, "session.save", json!({"path":donor}));
    fs::rename(file, media.join("moved.wav")).unwrap();
    e.defer_catalog = true;
    run(&mut e, "session.new", json!({"sample_rate":96000}));
    run(&mut e, "file.import_session_data", json!({"path":donor}));
    assert!(!online(&e));
    run(&mut e, "media.refresh", json!({}));
    let check = |e: &Engine| {
        let src = &e.session().sources[0];
        let audio = e.session().pool.get(src.id).unwrap();
        assert_eq!(src.sample_rate, 96_000);
        assert_eq!(src.frames, soundcraft_mix::source_frames(audio) as u64);
        assert_eq!(src.frames, 8000);
    };
    check(&e);
    assert!(e.undo());
    assert!(e.redo());
    check(&e);
    run(&mut e, "session.save", json!({"path":mix}));
    run(&mut e, "session.open", json!({"path":mix}));
    run(&mut e, "media.refresh", json!({}));
    check(&e);
}
