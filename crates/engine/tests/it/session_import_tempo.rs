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
    let change = donor.session().tempo.tempos().last().unwrap().tick as f64;

    for (bpm, rate) in [(70.0, 48_000), (180.0, 48_000), (70.0, 96_000)] {
        let mut e = Engine::default();
        e.execute("session.new", &json!({"sample_rate": rate})).unwrap();
        e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
        e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Keys"]})).unwrap();
        let s = e.session();
        let here = s.track_by_name("Keys").unwrap();
        let (was, mut is) = (beats(donor.session(), &there), beats(s, here));
        // The volume moves on over the tempo change, and has a point there now.
        is.retain(|at| (at - change).abs() > 0.2);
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

/// A volume ramp is a straight line in time. Over a tempo change, in either song, it gets a point there, so each note keeps
/// the level it had.
#[test]
fn the_notes_of_an_imported_track_keep_their_level_on_a_ramp_over_a_tempo_change() {
    let dir = tempfile::tempdir().unwrap();
    // Where the tempo changes, by beat, in the song that is read and in the one it comes into.
    for (n, (there, here)) in [(Some(8), None), (None, Some(8)), (Some(6), Some(10))].into_iter().enumerate() {
        let path = dir.path().join(format!("donor{n}.scraft"));
        let song = |bpm: f64, change: Option<i64>| {
            let mut e = Engine::default();
            e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
            if let Some(beat) = change {
                e.session_mut().tempo.set_tempo(beat * 960, 2.0 * bpm).unwrap();
            }
            e
        };
        let mut donor = song(120.0, there);
        donor.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
        let at = |s: &Session, beat: i64| s.tempo.tick_to_samples(beat * 960, s.sample_rate);
        for (beat, value) in [(0, 0.0), (16, -40.0)] {
            let at = at(donor.session(), beat);
            donor.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": value})).unwrap();
        }
        donor.execute("session.save_as", &json!({"path": path})).unwrap();
        let mut e = song(70.0, here);
        e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Keys"]})).unwrap();
        let level = |s: &Session, beat| s.track_by_name("Keys").unwrap().automation[0].value_at(at(s, beat), 0.0);
        for beat in 0..=16 {
            let (was, is) = (level(donor.session(), beat), level(e.session(), beat));
            assert!((was - is).abs() < 0.05, "beat {beat}: {was} dB is {is} dB (tempo change there {there:?}, here {here:?})");
        }
    }
}

/// At 133 BPM and 44.1 kHz most bar lines are between two samples.
#[test]
fn an_imported_clip_on_a_bar_line_is_on_the_sample_of_that_bar_line() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("donor.scraft");
    let mut donor = Engine::default();
    donor.execute("session.new", &json!({"sample_rate": 44_100})).unwrap();
    donor.execute("event.tempo", &json!({"bpm": 133.0})).unwrap();
    donor.execute("track.new", &json!({"kind": "instrument", "name": "Bars"})).unwrap();
    let bar = |s: &Session, n: i64| s.tempo.tick_to_samples(n * 4 * 960, s.sample_rate);
    for n in 0..8 {
        let (start, end) = (bar(donor.session(), n), bar(donor.session(), n + 1));
        donor.execute("midi.new_clip", &json!({"track": "Bars", "start": start, "length": end - start})).unwrap();
    }
    donor.execute("session.save_as", &json!({"path": path})).unwrap();
    let mut e = Engine::default();
    e.execute("session.new", &json!({"sample_rate": 96_000})).unwrap();
    e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
    e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Bars"]})).unwrap();
    let s = e.session();
    let places = |s: &Session| s.track_by_name("Bars").unwrap().clips().iter().map(|c| (c.start, c.end())).collect::<Vec<_>>();
    assert_eq!(places(s), (0..8).map(|n| (bar(s, n), bar(s, n + 1))).collect::<Vec<_>>());
    // So clearing a bar takes all of its clip away, and nothing of the next one.
    let (start, end) = (bar(s, 2), bar(s, 3));
    e.execute("edit.clear", &json!({"tracks": ["Bars"], "start": start, "end": end})).unwrap();
    assert_eq!(places(e.session()).len(), 7);
}
