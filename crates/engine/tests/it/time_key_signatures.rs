use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Session, TrackKind};

fn engine_with_keys() -> Engine {
    let mut session = Session::default();
    session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut engine = Engine::new(session);
    for (at, key) in [(10, "C major"), (48000, "D major"), (100000, "E major")] {
        engine.execute("event.add_key_change", &json!({"key": key, "at": at})).unwrap();
    }
    engine
}

fn keys(engine: &Engine) -> Vec<(u64, String)> {
    engine.session().key_signatures.iter().map(|(at, k)| (*at as u64, k.clone())).collect()
}

fn k(at: u64, key: &str) -> (u64, String) {
    (at, key.to_string())
}

#[test]
fn insert_time_moves_key_signatures() {
    let mut engine = engine_with_keys();
    let original = keys(&engine);
    engine.execute("event.insert_time", &json!({"start": 48000, "length": 1000})).unwrap();
    assert_eq!(keys(&engine), vec![k(10, "C major"), k(49000, "D major"), k(101000, "E major")]);
    engine.undo();
    assert_eq!(keys(&engine), original);
}

/// The music behind the cut keeps its key, also when the change to it was cut out.
#[test]
fn cut_time_moves_key_signatures_and_keeps_the_key_after_the_cut() {
    let (c, d, e_major) = ("C major", "D major", "E major");
    for (start, end, expected) in [
        (20, 60_000, vec![k(10, c), k(20, d), k(40_020, e_major)]),
        // From the start of the session, where nothing before the cut has a key.
        (0, 60_000, vec![k(0, d), k(40_000, e_major)]),
        // Every change is cut out.
        (0, 120_000, vec![k(0, e_major)]),
        // The next change lands on the cut.
        (20, 100_000, vec![k(10, c), k(20, e_major)]),
        // No change is cut out.
        (20, 40_000, vec![k(10, c), k(8_020, d), k(60_020, e_major)]),
    ] {
        let mut engine = engine_with_keys();
        let original = keys(&engine);
        engine.execute("event.cut_time", &json!({"start": start, "end": end})).unwrap();
        assert_eq!(keys(&engine), expected, "{start} to {end} cut");
        engine.undo();
        assert_eq!(keys(&engine), original);
    }
    // Cutting out a passage in another key leaves no change where the keys on both sides are the same.
    let mut engine = engine_with_keys();
    engine.session_mut().key_signatures = [(10, c), (48_000, d), (50_000, c)].map(|(at, key)| (at, key.to_string())).to_vec();
    engine.execute("event.cut_time", &json!({"start": 20, "end": 60_000})).unwrap();
    assert_eq!(keys(&engine), vec![k(10, c)]);
}
