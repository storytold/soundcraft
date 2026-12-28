use serde_json::json;
use soundcraft_engine::{Engine, TransportRequest, TransportStatus};
use soundcraft_model::Session;
use soundcraft_time::Range;

#[test]
fn replacing_session_resets_status_and_discards_old_transport_requests() {
    let mut engine = Engine::default();
    engine.transport = TransportStatus { playing: true, recording: true, record_ready: true, waiting_for_note: true, position: 48_000 };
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

/// With Wait for Note on, a Record from stop only arms the transport: a Play from a place queued
/// after it starts the take there and is not refused as if a take already ran. The Record button
/// (`transport.record_ready`) while recording punches out, so a take that it ends is ending.
#[test]
fn a_record_that_only_arms_lets_play_from_through_and_record_ready_ends_a_take() {
    let mut engine = Engine::default();
    engine.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
    engine.execute("mix.record_arm", &json!({"value": true})).unwrap();
    engine.execute("options.wait_for_note", &json!({"value": true})).unwrap();
    engine.execute("transport.record", &json!({})).unwrap();
    assert!(!engine.records_on(), "the Record only arms");
    engine.execute("transport.play", &json!({"from": 48_000})).expect("Play from a place in Record Ready");
    assert!(engine.records_on(), "the Play starts the take");
    engine.transport_requests.clear();
    engine.transport = TransportStatus { playing: true, recording: true, ..TransportStatus::default() };
    engine.execute("transport.record_ready", &json!({})).unwrap();
    assert!(engine.take_is_ending(), "the Record button punches out");
}
