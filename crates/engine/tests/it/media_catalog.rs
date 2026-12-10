//! Linked audio, and recordings found again in the Media Folders by the identity in their file.
#![cfg(any(unix, windows))]

use craft_audio::{AudioBuffer, BwfInfo, BwfUmid, EncodeOptions, encode};
use craft_media::mxf::{OpAtomPcm, PackageIds, write_opatom_pcm};
use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::autosave::{self, Autosaver};
use soundcraft_engine::io::{self, Recording, Take};
use soundcraft_engine::managed::Refresh;
use soundcraft_model::{Source, TrackId};
use soundcraft_time::Range;
use std::fs;
use std::path::{Path, PathBuf};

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
    let prepared = soundcraft_engine::io::decode_into(good.to_str().unwrap(), 48_000, &e.media_catalog, &media).unwrap();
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
    let (track, _, path) = io::plan_takes(e, dir, 1).remove(0);
    let first = io::take_into(&media, &path);
    let files = (1..).zip(parts).map(|(n, audio)| {
        let path = if n == 1 { first.clone() } else { io::take_part(&first, n) };
        let mut bytes = io::take_header(&path, rate, 1, audio.len() as u64).unwrap();
        bytes.extend(audio.iter().flat_map(|v| v.to_le_bytes()));
        fs::write(&path, bytes).unwrap();
        (track, path)
    });
    let files = files.collect();
    (Recording { start: 120, pass: None, punch: None, rate, takes: vec![Take { track, path: first, channels: 1 }] }, files)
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
        assert_eq!(io::place_recording(&mut e, &plan, files).len(), 3);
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
    assert_eq!(io::place_recording(&mut e, &plan, files.clone()).len(), 1);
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

/// A crash while recording into a Media Folder, or as the take was being placed.
#[test]
fn a_take_recorded_into_a_media_folder_is_recovered_after_a_crash() {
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
    assert_eq!(autosave::recover(&mut elsewhere, &left).unwrap().len(), 1);
    assert_eq!(fs::read(&files[1].1).unwrap(), bytes);
    assert!(autosave::waits_for_media_folder(&elsewhere, &left), "it can be recovered once the folder is there");

    for _ in 0..2 {
        let mut e = engine(&dir, &[&media]);
        assert_eq!(autosave::recover(&mut e, &left).unwrap(), Vec::<String>::new());
        assert!(!autosave::waits_for_media_folder(&e, &left));
        let heard: Vec<f32> = e.session().sources.iter().flat_map(|s| e.session().pool.get(s.id).unwrap().buffer.channels[0].clone()).collect();
        assert_eq!(heard, ramp(0, 1510));
        assert!(e.session().sources.iter().all(|s| s.media_identity.is_some()));
        assert_eq!(e.session().track(track).unwrap().clips()[0].start, 120);
        assert!(recordings(&media).iter().all(|name| !name.starts_with('.')));
    }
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
fn media_folders_are_checked_before_they_are_used() {
    let (_tmp, dir) = scratch();
    let mut e = Engine::default();
    assert!(e.execute("media.refresh", &json!({})).is_err(), "off until it is turned on");
    for bad in [
        json!({"enabled": true, "folders": ["relative"]}),
        json!({"enabled": true, "folders": [dir], "preferred": dir.join("elsewhere")}),
        json!({"enabled": true, "folders": [dir], "record_to": dir.join("elsewhere")}),
    ] {
        assert!(e.execute("media.configure", &bad).is_err(), "{bad}");
        assert!(!e.media_catalog.enabled);
    }
}
