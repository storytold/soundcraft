//! Linked audio, and recordings found again in the Media Folders by the identity in their file.
#![cfg(any(unix, windows))]

use craft_audio::{AudioBuffer, BwfInfo, BwfUmid, EncodeOptions, encode};
use craft_media::mxf::{OpAtomPcm, PackageIds, write_opatom_pcm};
use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::managed::Refresh;
use soundcraft_model::Source;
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
    for bad in [json!({"enabled": true, "folders": ["relative"]}), json!({"enabled": true, "folders": [dir], "preferred": dir.join("elsewhere")})] {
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
    let e = engine(&dir, &[&media]);
    let roots = AutomationRoots::new(&[&media], &[]).unwrap().unwrap();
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
