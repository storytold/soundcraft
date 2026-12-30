use serde_json::json;
use soundcraft_engine::{Engine, TransportRequest, TransportStatus};
use soundcraft_model::Session;
use soundcraft_time::Range;

#[test]
fn replacing_session_resets_status_and_discards_old_transport_requests() {
    let mut engine = Engine::default();
    engine.transport = TransportStatus { playing: true, recording: true, position: 48_000, paused: false, paused_selection: None };
    engine.execute("transport.play", &json!({"from": 96_000})).unwrap();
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

/// An engine paused at `at` with the edit insertion at 0.
fn paused_at(at: i64) -> Engine {
    let mut engine = Engine::default();
    engine.transport =
        TransportStatus { paused: true, paused_selection: Some(engine.session().edit.selection), position: at, ..TransportStatus::default() };
    engine
}

#[test]
fn rewind_and_fast_forward_step_from_the_paused_playhead() {
    let mut engine = paused_at(1_440_000);
    assert_eq!(engine.session().edit.selection.start, 0);
    engine.execute("transport.fast_forward", &json!({"seconds": 1})).unwrap();
    assert_eq!(engine.transport_requests, vec![TransportRequest::Locate(1_440_000 + 48_000)]);
    let mut engine = paused_at(1_440_000);
    engine.execute("transport.rewind", &json!({"seconds": 1})).unwrap();
    assert_eq!(engine.transport_requests, vec![TransportRequest::Locate(1_440_000 - 48_000)]);
}

#[test]
fn add_marker_uses_the_paused_playhead() {
    let mut engine = paused_at(1_440_000);
    engine.execute("markers.add", &json!({})).unwrap();
    assert_eq!(engine.session().markers.last().unwrap().start, 1_440_000);
}

#[test]
fn next_and_previous_marker_step_from_the_paused_playhead() {
    let mut engine = paused_at(1_440_000);
    for at in [480_000, 2_400_000] {
        engine.execute("markers.add", &json!({"name": "M", "at": at})).unwrap();
    }
    assert_eq!(engine.session().edit.selection.start, 0);
    engine.execute("markers.next", &json!({})).unwrap();
    assert_eq!(engine.transport_requests, vec![TransportRequest::Locate(2_400_000)]);
    let mut engine = paused_at(1_440_000);
    for at in [480_000, 2_400_000] {
        engine.execute("markers.add", &json!({"name": "M", "at": at})).unwrap();
    }
    engine.execute("markers.previous", &json!({})).unwrap();
    assert_eq!(engine.transport_requests, vec![TransportRequest::Locate(480_000)]);
}

#[test]
fn a_pause_ends_when_the_selection_changes() {
    let mut engine = paused_at(1_440_000);
    assert!(engine.is_paused());
    assert_eq!(engine.transport_position(), 1_440_000);
    engine.execute("edit.select", &json!({"start": 96_000})).unwrap();
    assert!(!engine.is_paused());
    assert_eq!(engine.transport_position(), 96_000);
    engine.execute("transport.fast_forward", &json!({"seconds": 1})).unwrap();
    assert_eq!(engine.transport_requests, vec![TransportRequest::Locate(96_000 + 48_000)]);
    assert_eq!(engine.execute("transport.status", &json!({})).unwrap()["paused"], json!(false));
}

#[test]
fn selecting_again_where_the_selection_already_is_ends_the_pause() {
    for params in [json!({"start": 0}), json!({"start": 0, "end": 0})] {
        let mut engine = paused_at(1_440_000);
        let before = engine.session().edit.selection;
        engine.execute("edit.select", &params).unwrap();
        assert_eq!(engine.session().edit.selection, before, "the click lands on the selection that is there");
        assert!(!engine.is_paused(), "{params}");
        assert_eq!(engine.transport_position(), before.start);
    }
    // Choosing tracks only leaves the selection, and the pause, alone.
    let mut engine = paused_at(1_440_000);
    engine.execute("edit.select", &json!({"tracks": []})).unwrap();
    assert!(engine.is_paused());
}
