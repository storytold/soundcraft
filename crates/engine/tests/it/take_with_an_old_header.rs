//! A take whose last header is older than its audio, because the take writer hit a bug: Stop places all of it.

use soundcraft_engine::io::{Recording, Take, finish_recording_keeping, take_header};
use soundcraft_model::TrackId;
use soundcraft_time::Range;

/// Stops a recording with `pass` and `punch` whose take holds `frames`, `header` of them in its header. Returns the
/// lengths of the clips, and whether the take's file is still there.
fn stop(name: &str, (header, frames): (u64, u64), pass: Option<i64>, punch: Option<Range>) -> (Vec<i64>, bool) {
    let dir = std::env::temp_dir().join(format!("soundcraft-old-header-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Vox_01.wav");
    let mut bytes = take_header(&path, 48_000, 1, header).unwrap();
    bytes.extend((0..frames).flat_map(|_| 0.25f32.to_le_bytes()));
    std::fs::write(&path, bytes).unwrap();
    let mut e = soundcraft_engine::Engine::default();
    let made = e.execute("track.new", &serde_json::json!({"name": "Vox", "format": "mono"})).unwrap();
    let track = TrackId(made["tracks"][0].as_u64().unwrap());
    let plan = Recording { start: 0, pass, punch, rate: 48_000, takes: vec![Take { track, path: path.clone(), channels: 1 }] };
    finish_recording_keeping(&mut e, &plan, vec![(track, path.clone())]);
    let lengths = e.session().track(track).unwrap().clips().iter().map(|c| c.length).collect();
    let there = path.exists();
    let _ = std::fs::remove_dir_all(&dir);
    (lengths, there)
}

/// Measured by its old header, such a take loses its end. One that no loop pass or punch keeps any of by that length is
/// not placed at all, and its file would be deleted with the audio in it.
#[test]
fn a_take_with_an_old_header_is_placed_whole() {
    let at = |start, end| Some(Range::new(start, end));
    // 1 s in the header, 1.9 s in the file.
    let take = (48_000, 91_200);
    assert_eq!(stop("plain", take, None, None), (vec![91_200], true));
    assert_eq!(stop("loop", take, Some(120_000), at(0, 120_000)), (vec![91_200], true), "past the middle of its first pass");
    assert_eq!(stop("punch", take, None, at(72_000, 120_000)), (vec![19_200], true), "punched in after the header was written");
    assert_eq!(stop("whole", (91_200, 91_200), None, None), (vec![91_200], true));
}
