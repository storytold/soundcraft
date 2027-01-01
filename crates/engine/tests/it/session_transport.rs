use serde_json::json;
use soundcraft_engine::{Engine, TransportRequest, TransportStatus};
use soundcraft_model::Session;
use soundcraft_time::Range;

#[test]
fn replacing_session_resets_status_and_discards_old_transport_requests() {
    let mut engine = Engine::default();
    engine.transport = TransportStatus { playing: true, recording: true, record_ready: true, position: 48_000 };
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

/// #1969: Down/Up put the left and right locators at the playhead, the play position while playing
/// and where Play starts while stopped (the insertion point while linked). Each moves on its own, even past the other. They are not
/// the timeline selection: with the timeline linked to the edit selection (the default), selecting
/// moves neither, and setting them moves no selection.
#[test]
fn locators_go_to_the_playhead_one_at_a_time_apart_from_the_selections() {
    let mut engine = Engine::default();
    assert!(engine.session().edit.link_timeline_edit);
    let locators = |e: &Engine| soundcraft_engine::cmd::locators(&e.session().edit);
    engine.transport = TransportStatus { playing: true, position: 48_000, ..TransportStatus::default() };
    engine.execute("edit.left_locator_at_playhead", &json!({})).unwrap();
    assert_eq!(locators(&engine), (48_000, 0), "setting L past R leaves R where it was");
    engine.transport.position = 144_000;
    engine.execute("edit.right_locator_at_playhead", &json!({})).unwrap();
    engine.transport.position = 200_000;
    engine.execute("edit.left_locator_at_playhead", &json!({})).unwrap();
    assert_eq!(locators(&engine), (200_000, 144_000), "L moves past R on its own");

    engine.transport.playing = false;
    engine.execute("edit.select", &json!({"start": 10_000, "end": 20_000})).unwrap();
    assert_eq!(locators(&engine), (200_000, 144_000), "a linked edit selection leaves the locators");
    let (edit, timeline) = (engine.session().edit.selection, engine.session().edit.timeline_selection);
    engine.execute("edit.left_locator_at_playhead", &json!({})).unwrap();
    assert_eq!(locators(&engine), (10_000, 144_000), "stopped, L goes to the insertion point");
    assert_eq!((engine.session().edit.selection, engine.session().edit.timeline_selection), (edit, timeline), "and moves no selection");
}

/// #1969: with the timeline unlinked, Play starts at the timeline selection, so a stopped playhead's
/// locator goes there, not to the edit insertion point.
#[test]
fn stopped_and_unlinked_a_locator_goes_where_play_starts() {
    let mut engine = Engine::default();
    engine.execute("options.link_timeline_edit", &json!({"value": false})).unwrap();
    engine.execute("edit.select", &json!({"start": 48_000, "timeline": true})).unwrap();
    engine.execute("edit.select", &json!({"start": 10_000})).unwrap();
    engine.execute("edit.left_locator_at_playhead", &json!({})).unwrap();
    assert_eq!(soundcraft_engine::cmd::locators(&engine.session().edit), (48_000, 0));
}

/// #1969: setting a locator is no undo step, so Undo and Redo of an earlier edit leave it where it is.
#[test]
fn undo_and_redo_of_other_edits_keep_the_locators() {
    let mut engine = Engine::default();
    engine.execute("track.new", &json!({"count": 1})).unwrap();
    engine.execute("edit.select", &json!({"start": 48_000})).unwrap();
    engine.execute("edit.left_locator_at_playhead", &json!({})).unwrap();
    let set = soundcraft_engine::cmd::locators(&engine.session().edit);
    assert!(engine.undo(), "the new track is undone");
    assert_eq!(soundcraft_engine::cmd::locators(&engine.session().edit), set, "Undo keeps L");
    assert!(engine.redo(), "the new track is redone");
    assert_eq!(soundcraft_engine::cmd::locators(&engine.session().edit), set, "Redo keeps L");
}
