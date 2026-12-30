//! New audio never takes the name of a file the session is missing: the clips of the missing file
//! would play the new audio in its place.

use craft_audio::AudioBuffer;
use serde_json::json;
#[cfg(unix)]
use soundcraft_engine::file_access::{AutomationRoots, confine};
use soundcraft_engine::{Engine, io};
use soundcraft_model::{ChannelFormat, FileFormat, TrackKind};
use std::path::{Path, PathBuf};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("soundcraft-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn add(e: &mut Engine, name: &str, level: f32) {
    let audio = AudioBuffer { sample_rate: e.session().sample_rate.hz(), channels: vec![vec![level; 480]] };
    io::add_source(e.session_mut(), name, audio, None, FileFormat::Wav);
}

fn save(e: &mut Engine, path: &Path) {
    io::save_session(e, &path.to_string_lossy()).unwrap();
}

/// The session at `path` with one source, whose file is gone.
fn with_a_missing_file(path: &Path, name: &str) -> Engine {
    let mut e = Engine::default();
    add(&mut e, name, 0.5);
    save(&mut e, path);
    std::fs::remove_file(path.with_file_name("Audio Files").join(format!("{name}.wav"))).unwrap();
    let mut e = Engine::default();
    assert_eq!(io::open_session(&mut e, path).unwrap().len(), 1);
    e
}

#[test]
fn a_save_gives_new_audio_another_name_than_a_missing_file() {
    let dir = Folder::new("missing-name-save");
    let path = dir.0.join("Song.scraft");
    let mut e = with_a_missing_file(&path, "Vox");
    add(&mut e, "Vox", -0.25);
    save(&mut e, &path);
    let mut again = Engine::default();
    assert_eq!(io::open_session(&mut again, &path).unwrap().len(), 1, "the first file is still reported missing");
    let s = again.session();
    let first: Vec<_> = s.sources.iter().map(|src| s.pool.get(src.id).map(|a| a.buffer.channels[0][0])).collect();
    assert_eq!(first, [None, Some(-0.25)]);
}

#[test]
fn a_take_gets_another_name_than_a_missing_file() {
    // The first take planned in a session with one source is number 2; a long one goes on in `-2`.
    for missing in ["Vox_02", "Vox_02-2"] {
        let dir = Folder::new("missing-name-take");
        let mut e = with_a_missing_file(&dir.0.join("Song.scraft"), missing);
        let track = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        e.execute("track.rename", &json!({"track": track.0, "name": "Vox"})).unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [track.0], "value": true})).unwrap();
        let (_, _, take) = io::plan_takes(&e, &dir.0, 1).unwrap().remove(0);
        assert_ne!(take.file_name().unwrap(), "Vox_02.wav", "{missing}.wav is missing");
    }
}

/// `한` in its two Unicode forms: split, as macOS often writes it, and composed. Both are letters, so both stay as they
/// are in a file name.
const FORMS: [(&str, &str); 2] = [("\u{1112}\u{1161}\u{11ab}", "\u{d55c}"), ("\u{d55c}", "\u{1112}\u{1161}\u{11ab}")];

/// macOS finds a file by either Unicode form of its name, so new audio takes neither from a missing file.
#[test]
fn a_missing_file_keeps_its_name_in_either_unicode_form() {
    for (gone, new) in FORMS {
        let dir = Folder::new("missing-name-form");
        let path = dir.0.join("Song.scraft");
        let mut e = with_a_missing_file(&path, gone);
        add(&mut e, new, -0.25);
        save(&mut e, &path);
        assert_ne!(e.session().sources[1].path, format!("Audio Files/{new}.wav"));
        let mut again = Engine::default();
        let missing = io::open_session(&mut again, &path).unwrap();
        let s = again.session();
        let plays: Vec<_> = s.sources.iter().map(|src| s.pool.get(src.id).map(|a| a.buffer.channels[0][0])).collect();
        assert_eq!((missing.len(), plays), (1, vec![None, Some(-0.25)]));
    }
}

#[test]
fn a_take_keeps_off_a_missing_name_in_either_unicode_form() {
    for (gone, new) in FORMS {
        let dir = Folder::new("missing-take-form");
        let mut e = with_a_missing_file(&dir.0.join("Song.scraft"), &format!("{gone}_02"));
        let track = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        e.execute("track.rename", &json!({"track": track.0, "name": new})).unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [track.0], "value": true})).unwrap();
        let (_, _, take) = io::plan_takes(&e, &dir.0, 1).unwrap().remove(0);
        assert_ne!(take.file_name().unwrap().to_str(), Some(format!("{new}_02.wav").as_str()));
    }
}

/// The song as last saved, and the versions Undo and Redo bring back, still play their files: one that
/// is gone from the folder keeps its name there too.
#[test]
fn a_take_and_a_long_import_keep_off_the_names_of_an_undone_and_of_the_saved_session() {
    for saved in [true, false] {
        let dir = Folder::new("missing-name-history");
        let mut e = Engine::default();
        let track = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        e.execute("track.rename", &json!({"track": track.0, "name": "Vox"})).unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [track.0], "value": true})).unwrap();
        let path = dir.0.join("Song.scraft");
        save(&mut e, &path);
        let before = e.session_arc();
        add(&mut e, "Vox_01", 0.5);
        e.push_undo("Import", before);
        if saved {
            save(&mut e, &path);
            e.undo();
            // A new edit leaves nothing to redo, so only the saved song has the file.
            let before = e.session_arc();
            e.session_mut().name = "Edited".into();
            e.push_undo("Edit", before);
            assert!(!e.can_redo());
        } else {
            save(&mut e, &path);
            let before = e.session_arc();
            e.session_mut().sources.clear();
            e.push_undo("Clear", before);
            save(&mut e, &path);
        }
        assert!(e.session().sources.is_empty());
        std::fs::remove_file(dir.0.join("Audio Files/Vox_01.wav")).unwrap();
        let large = io::LargeImport::for_session(&e, None).unwrap();
        assert!(large.named.contains("vox_01.wav"), "a long import, saved: {saved}");
        let (_, _, take) = io::plan_takes(&e, &dir.0, 1).unwrap().remove(0);
        assert_ne!(take.file_name().unwrap(), "Vox_01.wav", "a take, saved: {saved}");
    }
}

/// A session opened by a relative path, then saved by its full path: the version Undo brings back names
/// the same folder the first way, and keeps its names there.
#[cfg(unix)]
#[test]
fn a_missing_file_keeps_its_name_when_undo_has_the_folder_as_a_relative_path() {
    let dir = Folder::new("missing-name-relative");
    let up: PathBuf = std::env::current_dir().unwrap().components().skip(1).map(|_| "..").collect();
    // Deeper than the folder the test runs in: from here, the relative path leads somewhere else.
    let deep: PathBuf = up.components().map(|_| "deep").collect();
    let path = dir.0.join(deep).join("Song.scraft");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    drop(with_a_missing_file(&path, "Vox"));
    let relative = up.join(path.strip_prefix("/").unwrap());
    let mut e = Engine::default();
    e.execute("session.open", &json!({"path": relative})).unwrap();
    let before = e.session_arc();
    e.session_mut().sources.clear();
    e.push_undo("Clear", before);
    save(&mut e, &path);
    let large = io::LargeImport::for_session(&e, None).unwrap();
    assert!(large.named.contains("vox.wav"), "{:?}", large.named);
}

/// A stored path that ends in `.`, `..` or a separator names a folder, not a file in `Audio Files`:
/// it must not keep the missing file beside it, in the same folder spelling, from holding its name.
#[test]
fn a_path_naming_a_folder_does_not_free_the_name_of_a_missing_file() {
    let dir = Folder::new("missing-name-folder-path");
    let mut e = with_a_missing_file(&dir.0.join("Song.scraft"), "Vox");
    let missing = e.session().sources[0].clone();
    for odd in ["Audio Files/.", "Audio Files/..", "Audio Files/", r"Audio Files\.", r"Audio Files\..", r"Audio Files\"] {
        let mut src = missing.clone();
        src.path = odd.into();
        e.session_mut().sources.push(src);
    }
    for _ in 0..4 {
        assert!(io::LargeImport::for_session(&e, None).unwrap().named.contains("vox.wav"));
    }
}

/// A file name that looking up the stored path refuses (`Aux.wav`, `...`) says nothing about the other
/// files of its folder: they keep their names, in whatever order the paths are looked at.
#[test]
fn a_refused_file_name_does_not_free_the_name_of_a_missing_file_in_its_folder() {
    let dir = Folder::new("missing-name-refused");
    let mut e = with_a_missing_file(&dir.0.join("Song.scraft"), "Vox");
    add_refused_names(&mut e, "Audio Files/");
    for _ in 0..4 {
        assert!(io::LargeImport::for_session(&e, None).unwrap().named.contains("vox.wav"));
    }
}

/// Sources beside the first, missing, one, whose paths are `folder` and a file name that looking up a
/// stored path refuses.
fn add_refused_names(e: &mut Engine, folder: &str) {
    let missing = e.session().sources[0].clone();
    for refused in ["Aux.wav", "Con.wav", "Nul.wav", "Prn.wav", "COM1.wav", "LPT1.wav", "...", "a\u{1}.wav"] {
        let mut src = missing.clone();
        src.path = format!("{folder}{refused}");
        e.session_mut().sources.push(src);
    }
}

/// Files that go away while the session is open are written again by Save. Undo then goes back to the
/// names they had, which must still hold their own audio.
#[test]
fn undo_after_files_were_written_again_keeps_each_sources_audio() {
    let dir = Folder::new("missing-name-undo");
    let path = dir.0.join("Song.scraft");
    let mut e = Engine::default();
    add(&mut e, "Vox", 0.5);
    add(&mut e, "Vox", 0.25);
    save(&mut e, &path);
    std::fs::remove_dir_all(dir.0.join("Audio Files")).unwrap();
    let before = e.session_arc();
    e.session_mut().sources.swap(0, 1);
    e.push_undo("Reorder", before);
    save(&mut e, &path);
    e.undo();
    save(&mut e, &path);
    let mut again = Engine::default();
    assert_eq!(io::open_session(&mut again, &path).unwrap(), Vec::<String>::new());
    let s = again.session();
    let levels: Vec<_> = s.sources.iter().map(|src| s.pool.get(src.id).map(|a| a.buffer.channels[0][0])).collect();
    assert_eq!(levels, [Some(0.5), Some(0.25)]);
}

/// Saved into another folder, a missing file is still looked for in the old one: its name is free here.
#[test]
fn a_missing_file_keeps_no_name_in_another_folder() {
    for saved_there_before in [false, true] {
        let dir = Folder::new("missing-name-elsewhere");
        let mut e = with_a_missing_file(&dir.0.join("Old/Song.scraft"), "Vox");
        let new = dir.0.join("New/Song.scraft");
        if saved_there_before {
            save(&mut e, &new);
        }
        add(&mut e, "Vox", -0.25);
        save(&mut e, &new);
        assert!(dir.0.join("New/Audio Files/Vox.wav").is_file(), "saved there before: {saved_there_before}");
    }
}

/// The last name there is can still be used: no source has it yet while the save looks for one.
#[test]
fn a_save_can_use_the_last_free_name() {
    let dir = Folder::new("missing-name-last");
    let audio = dir.0.join("Audio Files");
    std::fs::create_dir_all(&audio).unwrap();
    std::fs::write(audio.join("Vox.wav"), "").unwrap();
    for k in 1..9_999 {
        std::fs::write(audio.join(format!("Vox_{k:02}.wav")), "").unwrap();
    }
    let mut e = Engine::default();
    add(&mut e, "Vox", 0.5);
    save(&mut e, &dir.0.join("Song.scraft"));
    assert!(audio.join("Vox_9999.wav").is_file());
}

/// A take or a long import saved into another folder than the one a missing file is looked for in:
/// the name is free in the new `Audio Files`, and still taken in the folder the file belongs to.
#[test]
fn a_take_and_a_long_import_keep_off_only_the_missing_names_of_their_own_folder() {
    let dir = Folder::new("missing-name-new-folder");
    let mut e = with_a_missing_file(&dir.0.join("Old/Song.scraft"), "Vox_02");
    let track = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    e.execute("track.rename", &json!({"track": track.0, "name": "Vox"})).unwrap();
    e.execute("mix.record_arm", &json!({"tracks": [track.0], "value": true})).unwrap();
    let new = dir.0.join("New");
    save(&mut e, &new.join("Song.scraft"));
    let (_, _, take) = io::plan_takes(&e, &dir.0, 1).unwrap().remove(0);
    assert_eq!(take, new.join("Audio Files/Vox_02.wav"), "free in the new folder");
    let large = io::LargeImport::for_session(&e, None).unwrap();
    assert!(!large.named.contains("vox_02.wav"));
    // Beside the file it is missing from, the name is still taken.
    let mut again = Engine::default();
    io::open_session(&mut again, dir.0.join("Old/Song.scraft")).unwrap();
    let large = io::LargeImport::for_session(&again, None).unwrap();
    assert!(large.named.contains("vox_02.wav"));
}

/// A missing file in another folder of the session's own keeps no name in `Audio Files`, whether
/// its audio was never loaded or it went away while open, so that Save writes it again.
#[test]
fn a_missing_file_in_a_sibling_folder_keeps_no_name_in_audio_files() {
    for loaded in [false, true] {
        let dir = Folder::new("missing-name-sibling");
        let path = dir.0.join("Song.scraft");
        let mut e = if loaded {
            let mut e = Engine::default();
            add(&mut e, "Vox", 0.5);
            save(&mut e, &path);
            std::fs::remove_file(dir.0.join("Audio Files/Vox.wav")).unwrap();
            e
        } else {
            with_a_missing_file(&path, "Vox")
        };
        e.session_mut().sources[0].path = "Samples/Vox.wav".into();
        add(&mut e, "Vox", -0.25);
        // The new audio is written first, before the other source can take the name itself.
        e.session_mut().sources.swap(0, 1);
        save(&mut e, &path);
        assert_eq!(e.session().sources[0].path, "Audio Files/Vox.wav", "loaded: {loaded}");
    }
}

/// The folder a missing file's name is kept in can be gone, and the session's path can be spelled
/// another way than the file's.
#[test]
fn a_missing_file_keeps_its_name_when_its_folder_is_gone() {
    let dir = Folder::new("missing-name-gone");
    let mut e = with_a_missing_file(&dir.0.join("Song.scraft"), "Vox");
    e.session_mut().sources[0].path = dir.0.join("Audio Files/Vox.wav").to_string_lossy().into_owned();
    std::fs::remove_dir_all(dir.0.join("Audio Files")).unwrap();
    e.path = Some(dir.0.join("Sub/../Song.scraft").to_string_lossy().into_owned());
    assert!(io::LargeImport::for_session(&e, None).unwrap().named.contains("vox.wav"));
    // A session written on Windows may separate folders with `\`.
    e.session_mut().sources[0].path = r"Audio Files\Vox.wav".into();
    assert!(io::LargeImport::for_session(&e, None).unwrap().named.contains("vox.wav"));
}

/// A folder can have two names, here a link and the folder it leads to: a missing file keeps its
/// name whichever of them its path and the session's use, also with `Audio Files` itself gone or a
/// link. A path that names another computer is not looked up.
#[cfg(unix)]
#[test]
fn a_missing_file_keeps_its_name_in_a_folder_reached_through_a_link() {
    let dir = Folder::new("missing-name-link");
    let (real, link) = (dir.0.join("Real"), dir.0.join("Link"));
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    // Not opened from a file, so that no saved version names the file by another path.
    let mut e = Engine::default();
    *e.session_mut() = with_a_missing_file(&real.join("Song.scraft"), "Vox").session().clone();
    // A file name that looking up the path refuses says nothing about the others of that folder.
    e.session_mut().sources[0].path = link.join("Audio Files/Vox.wav").to_string_lossy().into_owned();
    e.path = Some(real.join("Song.scraft").to_string_lossy().into_owned());
    add_refused_names(&mut e, &format!("{}/", link.join("Audio Files").display()));
    for _ in 0..4 {
        assert!(io::LargeImport::for_session(&e, None).unwrap().named.contains("vox.wav"));
    }
    e.session_mut().sources.truncate(1);
    let mut keeps = |file: String, session: &Path| {
        e.session_mut().sources[0].path = file;
        e.path = Some(session.join("Song.scraft").to_string_lossy().into_owned());
        io::LargeImport::for_session(&e, None).unwrap().named.contains("vox.wav")
    };
    let file = |folder: &Path| folder.join("Audio Files/Vox.wav").to_string_lossy().into_owned();
    assert!(keeps(file(&real), &link) && keeps(file(&link), &real));
    // Linux and macOS read `//folder` as `/folder`, so only the check of the path keeps it from being followed.
    assert!(!keeps(format!("/{}", file(&real)), &link));
    std::fs::remove_dir_all(real.join("Audio Files")).unwrap();
    assert!(keeps(file(&real), &link));
    let other = dir.0.join("Other");
    std::fs::create_dir(&other).unwrap();
    std::os::unix::fs::symlink(real.join("Audio Files"), other.join("Audio Files")).unwrap();
    std::fs::create_dir(real.join("Audio Files")).unwrap();
    assert!(keeps(file(&real), &other));
    // Save keeps off the name as well.
    keeps(file(&real), &link);
    add(&mut e, "Vox", -0.25);
    save(&mut e, &link.join("Song.scraft"));
    assert_eq!(e.session().sources[1].path, "Audio Files/Vox_01.wav");
    // A bare file name and one directly in the root are in different folders: neither decides for the other.
    let rooted = dir.0.join("Rooted");
    std::fs::create_dir(&rooted).unwrap();
    std::os::unix::fs::symlink("/", rooted.join("Audio Files")).unwrap();
    let mut r = Engine::default();
    *r.session_mut() = with_a_missing_file(&real.join("Song.scraft"), "Vox").session().clone();
    r.path = Some(rooted.join("Song.scraft").to_string_lossy().into_owned());
    let missing = r.session().sources[0].clone();
    r.session_mut().sources[0].path = "/Vox.wav".into();
    for bare in ["a.wav", "b.wav", "c.wav", "d.wav", "e.wav", "f.wav"] {
        let mut src = missing.clone();
        src.path = bare.into();
        r.session_mut().sources.push(src);
    }
    for _ in 0..4 {
        assert!(io::LargeImport::for_session(&r, None).unwrap().named.contains("vox.wav"));
    }
    // Where automation roots don't cover the folder a file is in, the file keeps its name: in the
    // open session, and in a version Undo brings back.
    let elsewhere = dir.0.join("Elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let mut e = Engine::default();
    *e.session_mut() = with_a_missing_file(&real.join("Song.scraft"), "Vox").session().clone();
    e.path = Some(real.join("Song.scraft").to_string_lossy().into_owned());
    e.session_mut().sources[0].path = link.join("Audio Files/Vox.wav").to_string_lossy().into_owned();
    let named = |e: &Engine, root: &Path| {
        let roots = AutomationRoots::new(&[root], &[]).unwrap();
        confine(roots.as_ref(), || io::LargeImport::for_session(e, None).unwrap().named.contains("vox.wav"))
    };
    assert!(named(&e, &dir.0) && named(&e, &elsewhere), "the open session");
    let before = e.session_arc();
    e.session_mut().sources.clear();
    e.push_undo("Clear", before);
    assert!(named(&e, &dir.0) && named(&e, &elsewhere), "a version Undo brings back");
}
