//! Tapping a beat sets the tempo from the average of the recent intervals (#1483).

use serde_json::json;
use soundcraft_engine::Engine;

fn tap(e: &mut Engine, ms: f64) {
    e.execute("event.tap_tempo", &json!({"time_ms": ms})).unwrap();
}

fn bpm(e: &Engine) -> f64 {
    e.session().tempo.tempo_at_tick(0)
}

#[test]
fn taps_at_a_steady_interval_set_the_matching_tempo() {
    let mut e = Engine::default();
    for k in 0..4 {
        tap(&mut e, 1_000.0 + 600.0 * k as f64);
    }
    assert!((bpm(&e) - 100.0).abs() < 1e-6, "bpm {}", bpm(&e));
}

#[test]
fn a_single_tap_leaves_the_tempo_and_the_history_alone() {
    let mut e = Engine::default();
    let before = bpm(&e);
    tap(&mut e, 5_000.0);
    assert_eq!(bpm(&e), before);
    assert!(e.undo_history().is_empty(), "history: {:?}", e.undo_history());
}

#[test]
fn a_long_gap_starts_a_new_series() {
    let mut e = Engine::default();
    tap(&mut e, 0.0);
    tap(&mut e, 400.0);
    let first = bpm(&e);
    // The first tap after a pause only starts the count again.
    tap(&mut e, 10_000.0);
    assert_eq!(bpm(&e), first);
    tap(&mut e, 10_750.0);
    assert!((bpm(&e) - 80.0).abs() < 1e-6, "the new series must ignore the old taps: bpm {}", bpm(&e));
}

#[test]
fn recent_taps_outweigh_old_ones_in_a_long_series() {
    let mut e = Engine::default();
    let mut t = 0.0;
    for _ in 0..12 {
        tap(&mut e, t);
        t += 600.0;
    }
    for _ in 0..12 {
        tap(&mut e, t);
        t += 400.0;
    }
    assert!((bpm(&e) - 150.0).abs() < 1e-6, "bpm {}", bpm(&e));
}

#[test]
fn tapping_faster_than_the_tempo_range_clamps_to_its_top() {
    let mut e = Engine::default();
    for k in 0..4 {
        tap(&mut e, 10.0 * k as f64);
    }
    let top = bpm(&e);
    assert!(top > 120.0);
    assert!(e.execute("event.tempo", &json!({"bpm": top + 0.001})).is_err(), "{top} is not the top of the range");
}

#[test]
fn a_series_of_taps_is_one_undo_step() {
    let mut e = Engine::default();
    let before = bpm(&e);
    for k in 0..6 {
        tap(&mut e, 400.0 * k as f64);
    }
    assert_ne!(bpm(&e), before);
    assert_eq!(e.undo_history().len(), 1, "history: {:?}", e.undo_history());
    assert!(e.undo());
    assert_eq!(bpm(&e), before);
}

#[test]
fn a_new_series_is_its_own_undo_step() {
    let mut e = Engine::default();
    tap(&mut e, 0.0);
    tap(&mut e, 500.0);
    let first = bpm(&e);
    tap(&mut e, 10_000.0);
    tap(&mut e, 10_750.0);
    assert!(e.undo());
    assert_eq!(bpm(&e), first);
}

#[test]
fn tapping_without_a_time_is_refused() {
    let mut e = Engine::default();
    assert!(e.execute("event.tap_tempo", &json!({})).is_err());
}

#[test]
fn a_tap_after_undoing_another_edit_is_its_own_step_and_clears_redo() {
    let mut e = Engine::default();
    tap(&mut e, 0.0);
    tap(&mut e, 600.0);
    e.execute("event.tempo", &json!({"bpm": 80, "at": 0})).unwrap();
    assert!(e.undo());
    assert!(e.can_redo());
    // The document is back to what the taps left, but the 80 BPM edit still waits in redo.
    tap(&mut e, 1_100.0);
    assert!(!e.can_redo(), "a new tap must drop the undone edit from redo");
    assert_eq!(e.undo_history().len(), 2, "history: {:?}", e.undo_history());
    assert!(e.undo());
    assert!((bpm(&e) - 100.0).abs() < 1e-6, "undo must bring back the first series: bpm {}", bpm(&e));
}

#[test]
fn taps_in_a_replaced_session_do_not_count_for_the_new_one() {
    let mut e = Engine::default();
    let fresh = e.session().clone();
    let start = bpm(&e);
    tap(&mut e, 0.0);
    tap(&mut e, 600.0);
    e.replace_session(fresh);
    tap(&mut e, 1_100.0);
    assert_eq!(bpm(&e), start, "the first tap in the new session only starts the count");
}

/// Scrolling the view between taps, as follow-scroll does during playback, keeps the series one undo step.
#[test]
fn scrolling_between_taps_keeps_the_series_one_undo_step() {
    let mut e = Engine::default();
    let before = bpm(&e);
    // Each tap changes the tempo: 100, then about 109, then 120 BPM.
    tap(&mut e, 0.0);
    tap(&mut e, 600.0);
    e.execute("view.scroll", &json!({"to": 48_000})).unwrap();
    tap(&mut e, 1_100.0);
    e.execute("view.scroll", &json!({"to": 96_000})).unwrap();
    tap(&mut e, 1_500.0);
    assert!((bpm(&e) - 120.0).abs() < 1e-6, "bpm {}", bpm(&e));
    assert_eq!(e.undo_history().len(), 1, "history: {:?}", e.undo_history());
    assert!(e.undo());
    assert_eq!(bpm(&e), before);
}

/// An edit between taps closes the series' undo step: the next tap starts its own.
#[test]
fn an_edit_between_taps_starts_a_new_undo_step() {
    let mut e = Engine::default();
    tap(&mut e, 0.0);
    tap(&mut e, 600.0);
    e.execute("track.new", &json!({"name": "A"})).unwrap();
    tap(&mut e, 1_100.0);
    assert_eq!(e.undo_history().len(), 3, "history: {:?}", e.undo_history());
}

/// Undoing the series ends its step: an edit made next is its own step, and a later tap doesn't join it.
#[test]
fn a_tap_after_undoing_the_series_does_not_join_the_next_edit() {
    let mut e = Engine::default();
    tap(&mut e, 0.0);
    tap(&mut e, 600.0);
    assert!(e.undo());
    e.execute("event.tempo", &json!({"bpm": 80.0, "at": 0})).unwrap();
    tap(&mut e, 1_100.0);
    assert!((bpm(&e) - 60_000.0 / 550.0).abs() < 1e-6, "bpm {}", bpm(&e));
    assert!(e.undo());
    assert_eq!(bpm(&e), 80.0, "undoing the tap keeps the edit before it");
}

/// A change with no undo step of its own (a track's real-time MIDI transpose) still ends the series' step, so
/// undoing the next tap goes back to the tempo before that tap.
#[test]
fn a_document_change_without_an_undo_step_ends_the_series_step() {
    let mut e = Engine::default();
    let track = e.execute("track.new", &json!({"kind": "instrument"})).unwrap()["tracks"][0].clone();
    tap(&mut e, 0.0);
    tap(&mut e, 600.0);
    let steps = e.undo_history().len();
    let before = e.session_arc();
    e.execute("event.midi_rtp", &json!({"tracks": [track], "transpose": 3})).unwrap();
    assert!(!std::sync::Arc::ptr_eq(&before, &e.session_arc()), "the transpose changes the document");
    assert_eq!(e.undo_history().len(), steps, "and adds no undo step");
    tap(&mut e, 1_100.0);
    assert!(e.undo());
    assert!((bpm(&e) - 100.0).abs() < 1e-6, "bpm {}", bpm(&e));
}

/// Commands that leave the document as it was, a listing or one that fails, don't split the series' step.
#[test]
fn commands_that_change_nothing_between_taps_keep_the_series_one_undo_step() {
    let mut e = Engine::default();
    let before = bpm(&e);
    tap(&mut e, 0.0);
    tap(&mut e, 600.0);
    e.execute("event.midi_track_offsets", &json!({})).unwrap();
    tap(&mut e, 1_100.0);
    assert_eq!(e.undo_history().len(), 1, "after a listing: {:?}", e.undo_history());
    assert!(e.execute("event.tempo", &json!({"bpm": -1.0, "at": 0})).is_err());
    tap(&mut e, 1_500.0);
    assert_eq!(e.undo_history().len(), 1, "after a refused edit: {:?}", e.undo_history());
    assert!(e.undo());
    assert_eq!(bpm(&e), before);
}

/// A change written straight to the session, as the Metadata Inspector writes the comments, ends the series'
/// step: undoing the next tap keeps it.
#[test]
fn a_direct_session_change_between_taps_survives_undoing_the_next_tap() {
    let mut e = Engine::default();
    tap(&mut e, 0.0);
    tap(&mut e, 600.0);
    e.session_mut().comments = "take two".into();
    tap(&mut e, 1_100.0);
    assert!(e.undo());
    assert_eq!(e.session().comments, "take two");
    assert!((bpm(&e) - 100.0).abs() < 1e-6, "bpm {}", bpm(&e));
}

/// Playback crossing into the next tempo section starts a new series: that section changes only after a second tap
/// inside it, in its own undo step, and the earlier section keeps the tempo tapped for it.
#[test]
fn tapping_across_a_tempo_change_starts_a_new_series_for_the_next_section() {
    let mut e = Engine::default();
    e.execute("event.tempo", &json!({"bpm": 100.0, "at": 0})).unwrap();
    e.execute("event.tempo", &json!({"bpm": 140.0, "at": 480_000})).unwrap();
    let steps = e.undo_history().len();
    let tap_at = |e: &mut Engine, ms: f64, at: i64| {
        e.execute("event.tap_tempo", &json!({"time_ms": ms, "at": at})).unwrap();
    };
    let tempo_at = |e: &Engine, at: i64| {
        let s = e.session();
        s.tempo.tempo_at_tick(s.tempo.samples_to_ticks(at, s.sample_rate))
    };
    tap_at(&mut e, 0.0, 0);
    tap_at(&mut e, 500.0, 0);
    assert!((tempo_at(&e, 0) - 120.0).abs() < 1e-6, "first section: {}", tempo_at(&e, 0));
    // The next tap lands in the second section, which keeps its tempo until a second tap there.
    tap_at(&mut e, 1_000.0, 500_000);
    assert_eq!(tempo_at(&e, 500_000), 140.0);
    assert!((tempo_at(&e, 0) - 120.0).abs() < 1e-6, "first section: {}", tempo_at(&e, 0));
    tap_at(&mut e, 1_600.0, 500_000);
    assert!((tempo_at(&e, 500_000) - 100.0).abs() < 1e-6, "second section: {}", tempo_at(&e, 500_000));
    assert!((tempo_at(&e, 0) - 120.0).abs() < 1e-6, "first section: {}", tempo_at(&e, 0));
    assert_eq!(e.undo_history().len(), steps + 2, "history: {:?}", e.undo_history());
    assert!(e.undo());
    assert_eq!(tempo_at(&e, 500_000), 140.0);
    assert!((tempo_at(&e, 0) - 120.0).abs() < 1e-6, "undoing the second section keeps the first");
}
