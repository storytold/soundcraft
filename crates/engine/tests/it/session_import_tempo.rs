//! A ticks-based MIDI track that Import Session Data brings into a session at another tempo is whole and on its bars.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_engine::demo::demo_engine;
use soundcraft_model::{ClipContent, Session, Track};

/// Where `at` is in `s`, in ticks.
fn tick(s: &Session, at: i64) -> f64 {
    s.tempo.samples_to_ticks_f(at, s.sample_rate)
}

/// The ticks at which each clip of `tr` starts and ends, and at which its automation has points.
fn beats(s: &Session, tr: &Track) -> Vec<f64> {
    let clips = tr.clips().iter().flat_map(|c| [c.start, c.end()]);
    clips.chain(tr.automation.iter().flat_map(|lane| lane.points.iter().map(|p| p.at))).map(|at| tick(s, at)).collect()
}

/// The notes of `tr` that start inside their clip, as they are played.
fn heard(s: &Session, tr: &Track) -> usize {
    let inside = |c: &soundcraft_model::Clip| match &c.content {
        ClipContent::Midi { sequence } => {
            let first = tick(s, c.start);
            sequence.notes.iter().filter(|n| first + (n.start as f64) < tick(s, c.end())).count()
        }
        _ => 0,
    };
    tr.clips().iter().map(inside).sum()
}

#[test]
fn an_imported_midi_track_keeps_its_bars_and_all_its_notes_at_another_tempo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("donor.scraft");
    let mut donor = demo_engine();
    // Two clips that touch, a tempo change in the middle, and a volume move.
    donor.execute("event.tempo", &json!({"bpm": 131.0, "at": 700_000})).unwrap();
    donor.execute("edit.separate", &json!({"tracks": ["Keys"], "start": 600_000, "end": 600_000})).unwrap();
    for (at, value) in [(500_000, -20.0), (500_001, -3.0), (900_000, -12.0)] {
        donor.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": value})).unwrap();
    }
    donor.execute("session.save_as", &json!({"path": path})).unwrap();
    let there = donor.session().track_by_name("Keys").unwrap().clone();
    assert!(there.ticks_timebase && there.clips().len() > 1);

    for (bpm, rate) in [(70.0, 48_000), (180.0, 48_000), (70.0, 96_000)] {
        let mut e = Engine::default();
        e.execute("session.new", &json!({"sample_rate": rate})).unwrap();
        e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
        e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Keys"]})).unwrap();
        let s = e.session();
        let here = s.track_by_name("Keys").unwrap();
        let (was, is) = (beats(donor.session(), &there), beats(s, here));
        assert_eq!(is.len(), was.len(), "no clip or point is lost at {bpm} BPM");
        for (was, is) in was.iter().zip(&is) {
            assert!((was - is).abs() < 0.2, "tick {was} is at {is} at {bpm} BPM and {rate} Hz");
        }
        assert_eq!(heard(s, here), heard(donor.session(), &there), "the same notes play at {bpm} BPM");
        assert!(here.clips().windows(2).all(|c| c[0].end() <= c[1].start), "clips that touched don't overlap");
        let points = &here.automation[0].points;
        assert!(points.windows(2).all(|p| p[0].at < p[1].at), "a step stays a step");
    }
}

/// A clip too short to have a place at the new tempo would lie on top of the next one.
#[test]
fn an_imported_sliver_does_not_overlap_the_next_clip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("donor.scraft");
    let mut donor = demo_engine();
    for start in 600_000..600_004 {
        donor.execute("edit.separate", &json!({"tracks": ["Keys"], "start": start, "end": start})).unwrap();
    }
    assert!(donor.session().track_by_name("Keys").unwrap().clips().iter().filter(|c| c.length == 1).count() > 1);
    donor.execute("session.save_as", &json!({"path": path})).unwrap();
    let mut e = Engine::default();
    e.execute("event.tempo", &json!({"bpm": 400.0})).unwrap();
    e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Keys"]})).unwrap();
    let clips = e.session().track_by_name("Keys").unwrap().clips();
    assert!(clips.windows(2).all(|c| c[0].end() <= c[1].start), "{:?}", clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>());
}

/// The clips of a track set to samples keep their time, as audio does.
#[test]
fn an_imported_track_that_is_samples_based_keeps_its_time_at_another_tempo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("donor.scraft");
    let mut donor = demo_engine();
    donor.execute("track.timebase", &json!({"tracks": ["Lead"], "ticks": false})).unwrap();
    donor.execute("session.save_as", &json!({"path": path})).unwrap();
    let mut e = Engine::default();
    e.execute("event.tempo", &json!({"bpm": 70.0})).unwrap();
    e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Lead", "Snare"]})).unwrap();
    for name in ["Lead", "Snare"] {
        let places = |e: &Engine| e.session().track_by_name(name).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>();
        assert_eq!(places(&e), places(&donor), "{name}");
    }
}

/// At 70 BPM the copies of a one bar loop differ by a sample, and behind a tempo change by far more.
#[test]
fn an_imported_loop_is_still_one_loop_at_another_tempo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("donor.scraft");
    let mut donor = Engine::default();
    donor.execute("track.new", &json!({"kind": "instrument", "name": "Bar"})).unwrap();
    donor.execute("midi.new_clip", &json!({"track": "Bar", "start": 0, "length": 96_000})).unwrap();
    let clip = donor.session().track_by_name("Bar").unwrap().clips()[0].id;
    // Four copies and a half.
    donor.execute("clip.loop", &json!({"clip": clip, "length": 432_000})).unwrap();
    donor.execute("session.save_as", &json!({"path": path})).unwrap();
    for change in [false, true] {
        let mut e = Engine::default();
        e.execute("event.tempo", &json!({"bpm": 70.0})).unwrap();
        if change {
            e.execute("event.tempo", &json!({"bpm": 133.0, "at": 300_000})).unwrap();
        }
        e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Bar"]})).unwrap();
        let clips = e.session().track_by_name("Bar").unwrap().clips().to_vec();
        assert_eq!(clips.len(), 5);
        e.execute("clip.unloop", &json!({"clip": clips[2].id})).unwrap();
        assert_eq!(e.session().track_by_name("Bar").unwrap().clips(), &clips[..1], "tempo change: {change}");
    }
}
