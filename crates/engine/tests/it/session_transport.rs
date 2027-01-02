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
    for queued in [TransportRequest::Play, TransportRequest::Record(Default::default())] {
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
    engine.transport = TransportStatus {
        playing: true,
        recording: true,
        record_ready: true,
        waiting_for_note: true,
        position: 48_000,
        paused: false,
        paused_selection: None,
    };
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
    assert_eq!(engine.transport_requests, vec![TransportRequest::Step(1_440_000 + 48_000)]);
    let mut engine = paused_at(1_440_000);
    engine.execute("transport.rewind", &json!({"seconds": 1})).unwrap();
    assert_eq!(engine.transport_requests, vec![TransportRequest::Step(1_440_000 - 48_000)]);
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
    assert_eq!(engine.transport_requests, vec![TransportRequest::Cue(2_400_000)]);
    let mut engine = paused_at(1_440_000);
    for at in [480_000, 2_400_000] {
        engine.execute("markers.add", &json!({"name": "M", "at": at})).unwrap();
    }
    engine.execute("markers.previous", &json!({})).unwrap();
    assert_eq!(engine.transport_requests, vec![TransportRequest::Cue(480_000)]);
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
    assert_eq!(engine.transport_requests, vec![TransportRequest::Step(96_000 + 48_000)]);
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
