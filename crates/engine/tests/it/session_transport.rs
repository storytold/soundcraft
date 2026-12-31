use serde_json::json;
use soundcraft_engine::{Engine, TransportRequest, TransportStatus};
use soundcraft_model::Session;
use soundcraft_time::Range;

#[test]
fn audition_captures_each_selection_edge_from_the_stored_roll_lengths() {
    let mut session = Session::default();
    session.edit.selection = Range::new(400, 600);
    session.edit.pre_roll = 30;
    session.edit.post_roll = 20;
    session.edit.pre_post_roll = false;
    session.edit.loop_playback = true;
    let mut engine = Engine::new(session);
    let selection = engine.session().edit.selection;

    for (part, from, to) in [
        ("pre_roll", 370, 400),
        ("post_roll", 600, 620),
        ("start", 400, 420),
        ("start_with_pre_roll", 370, 420),
        ("end", 570, 600),
        ("end_with_post_roll", 570, 620),
    ] {
        let params = json!({"part": part});
        assert_eq!(engine.execute("transport.audition", &params).unwrap(), json!({"from": from, "to": to}));
        assert_eq!(std::mem::take(&mut engine.transport_requests), [TransportRequest::AuditionRange(Range::new(from, to))]);
        assert_eq!(engine.session().edit.selection, selection);
        assert!(!engine.transport.playing);
        assert!(!engine.is_dirty());
    }
}

#[test]
fn audition_handles_insertion_clamps_at_zero_and_refuses_an_empty_or_busy_range() {
    let mut session = Session::default();
    session.edit.selection = Range::point(10);
    session.edit.pre_roll = 30;
    session.edit.post_roll = 20;
    let mut engine = Engine::new(session);
    for (part, from, to) in [("pre_roll", 0, 10), ("post_roll", 10, 30)] {
        engine.execute("transport.audition", &json!({"part": part})).unwrap();
        assert_eq!(engine.transport_requests.pop(), Some(TransportRequest::AuditionRange(Range::new(from, to))));
        assert_eq!(engine.session().edit.selection, Range::point(10));
    }
    let params = json!({"part": "post_roll"});
    engine.execute("options.post_roll", &json!({"length": 0})).unwrap();
    assert!(engine.execute("transport.audition", &params).unwrap_err().to_string().contains("empty"));
    assert!(engine.execute("transport.audition", &json!({"part": "other"})).is_err());

    engine.execute("options.post_roll", &json!({"length": 20})).unwrap();
    for (playing, recording) in [(true, false), (false, true)] {
        engine.transport.playing = playing;
        engine.transport.recording = recording;
        assert!(engine.execute("transport.audition", &params).is_err());
        assert!(engine.transport_requests.is_empty());
        assert_eq!(engine.session().edit.selection, Range::point(10));
    }

    // Requests still waiting for the window count, as the transport flags do not change until they run.
    engine.transport = TransportStatus::default();
    for queued in [TransportRequest::Play, TransportRequest::Record] {
        engine.transport_requests = vec![queued];
        assert!(engine.execute("transport.audition", &params).is_err());
        assert_eq!(engine.transport_requests.len(), 1, "the refused audition queued nothing");
    }
    engine.transport.playing = true;
    engine.transport_requests = vec![TransportRequest::Stop];
    engine.execute("transport.audition", &params).unwrap();
    assert_eq!(engine.transport_requests, [TransportRequest::Stop, TransportRequest::AuditionRange(Range::new(10, 30))]);
}

#[test]
fn replacing_session_resets_status_and_discards_old_transport_requests() {
    let mut engine = Engine::default();
    engine.transport = TransportStatus { playing: true, recording: true, position: 48_000 };
    engine.execute("transport.play", &json!({})).unwrap();
    engine.execute("transport.record", &json!({})).unwrap();
    let mut session = Session::default();
    session.edit.selection = Range::point(12_000);
    engine.replace_session(session);
    assert_eq!(engine.transport, TransportStatus { position: 12_000, ..TransportStatus::default() });
    assert_eq!(engine.transport_requests, vec![TransportRequest::ResetSession]);
    assert!(!engine.is_dirty());
}

#[test]
fn failed_new_session_keeps_the_current_transport() {
    let mut engine = Engine::default();
    engine.transport = TransportStatus { playing: true, position: 48_000, ..TransportStatus::default() };
    engine.execute("transport.play", &json!({})).unwrap();
    let status = engine.transport;
    let requests = engine.transport_requests.clone();
    assert!(engine.execute("session.new", &json!({"sample_rate": 0})).is_err());
    assert_eq!(engine.transport, status);
    assert_eq!(engine.transport_requests, requests);
}
