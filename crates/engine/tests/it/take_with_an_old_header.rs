//! A take whose last header is older than its audio, because the take writer hit a bug: Stop places all of it, or keeps
//! its files and says so.

use soundcraft_engine::file_access::{AutomationRoots, confine};
use soundcraft_engine::io::{Recording, Take, finish_recording_keeping, take_header, take_part};
use soundcraft_model::TrackId;
use soundcraft_time::Range;
use std::path::Path;

fn header(frames: u64) -> Vec<u8> {
    take_header(Path::new("Vox_01.wav"), 48_000, 1, frames).unwrap()
}

fn range(start: i64, end: i64) -> Option<Range> {
    Some(Range::new(start, end))
}

/// Stops a recording with `pass` and `punch` whose take is `files`, each its header and the frames after it. Returns the
/// lengths of the clips, whether all the files are still there, and what Stop said went wrong.
fn stop(name: &str, files: &[(Vec<u8>, usize)], pass: Option<i64>, punch: Option<Range>) -> (Vec<i64>, bool, Vec<String>) {
    stop_in(name, files, pass, punch, false)
}

/// [`stop`], with the take's folder readable but not writable to automation when `read_only`.
fn stop_in(name: &str, files: &[(Vec<u8>, usize)], pass: Option<i64>, punch: Option<Range>, read_only: bool) -> (Vec<i64>, bool, Vec<String>) {
    let dir = std::env::temp_dir().join(format!("soundcraft-old-header-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut e = soundcraft_engine::Engine::default();
    let made = e.execute("track.new", &serde_json::json!({"name": "Vox", "format": "mono"})).unwrap();
    let track = TrackId(made["tracks"][0].as_u64().unwrap());
    let first = dir.join("Vox_01.wav");
    let paths: Vec<_> = (1..=files.len()).map(|n| if n == 1 { first.clone() } else { take_part(&first, n) }).collect();
    for (path, (header, frames)) in paths.iter().zip(files) {
        std::fs::write(path, [header.clone(), 0.25f32.to_le_bytes().repeat(*frames)].concat()).unwrap();
    }
    let plan = Recording {
        start: 0,
        pass,
        punch,
        placement_offset: 0,
        record_offset: 0,
        rate: 48_000,
        takes: vec![Take { track, path: first, channels: 1, bus: false, input_offset: 0 }],
        new_playlists: false,
        placed: Vec::new(),
    };
    let roots = if read_only { AutomationRoots::new(&[&dir], &[]).unwrap() } else { None };
    let (placed, _) = confine(roots.as_ref(), || finish_recording_keeping(&mut e, &plan, paths.iter().map(|path| (track, path.clone())).collect()));
    let lengths = e.session().track(track).unwrap().clips().iter().map(|c| c.length).collect();
    let there = paths.iter().all(|path| path.exists());
    let _ = std::fs::remove_dir_all(&dir);
    (lengths, there, placed.load_errors)
}

/// Measured by its old header, such a take loses its end. One that no loop pass or punch keeps any of by that length is
/// not placed at all, and its file would be deleted with the audio in it.
#[test]
fn a_take_with_an_old_header_is_placed_whole() {
    // 1 s in the header, 1.9 s in the file.
    let take = [(header(48_000), 91_200)];
    let placed = |length| (vec![length], true, Vec::new());
    assert_eq!(stop("plain", &take, None, None), placed(91_200));
    assert_eq!(stop("loop", &take, Some(120_000), range(0, 120_000)), placed(91_200), "past the middle of its first pass");
    assert_eq!(stop("punch", &take, None, range(72_000, 120_000)), placed(19_200), "punched in after the header was written");
    assert_eq!(stop("whole", &[(header(91_200), 91_200)], None, None), placed(91_200));
}

/// When Stop can't bring that header up to date (here it isn't quite one the recorder writes, so it is left alone), the
/// take is placed as far as its header goes. None of its files is deleted, whatever a loop pass or punch keeps of that
/// length, and Stop names the file.
#[test]
fn a_take_whose_header_stays_old_is_kept_and_reported() {
    let mut damaged = header(48_000);
    damaged[20] = 1;
    let take = [(damaged, 91_200)];
    let two_files = [(header(30_000), 30_000), take[0].clone()];
    for (name, files, pass, punch, lengths) in [
        ("kept-plain", &take[..], None, None, vec![48_000]),
        ("kept-loop", &take[..], Some(120_000), range(0, 120_000), vec![]),
        ("kept-punch", &take[..], None, range(72_000, 120_000), vec![]),
        ("kept-files", &two_files[..], None, range(100_000, 120_000), vec![]),
    ] {
        let (placed, there, errors) = stop(name, files, pass, punch);
        assert_eq!((placed, there), (lengths, true), "{name}");
        assert!(errors.len() == 1 && errors[0].contains("Vox_01"), "{name}: {errors:?}");
    }
}

/// Stop under automation folders that may be read but not written doesn't rewrite the header: the file is left as it
/// is, the take is placed as far as its header goes, and Stop names the file.
#[test]
fn a_take_in_a_folder_that_cannot_be_written_keeps_its_old_header() {
    let (placed, there, errors) = stop_in("read-only", &[(header(48_000), 91_200)], None, None, true);
    assert_eq!((placed, there), (vec![48_000], true));
    assert!(errors.len() == 1 && errors[0].contains("Vox_01"), "{errors:?}");
}

/// Stop names every file of a take that it couldn't bring up to date, not just the first. One that can't be read at all
/// either is named once.
#[test]
fn each_file_of_a_take_that_stays_old_is_reported_once() {
    let mut damaged = header(30_000);
    damaged[20] = 1;
    let (old, unreadable) = ((damaged, 60_000), (b"not a take".to_vec(), 0));
    for (name, files) in [("both-old", [old.clone(), old.clone()]), ("one-unreadable", [old, unreadable])] {
        let (_, there, errors) = stop(name, &files, None, None);
        let named = |file: &str| errors.iter().filter(|e| e.contains(file)).count();
        assert_eq!((there, errors.len(), named("Vox_01.wav"), named("Vox_01-2.wav")), (true, 2, 1, 1), "{name}: {errors:?}");
    }
}
