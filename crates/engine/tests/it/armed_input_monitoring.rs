//! Options > Monitor Input on Record-Enabled Tracks, reached headless through its command.
use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_mix::MixEngine;
use soundcraft_model::{ChannelFormat, Route, TrackKind};

/// Output of one stopped block for a session whose only track is record-enabled on In 1.
fn stopped_block(e: &Engine) -> f32 {
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.input = vec![vec![0.25; 512]];
    eng.monitor_only = true;
    let mut out = vec![vec![0.0; 512]; 2];
    eng.render(e.session(), 0, 512, &mut out);
    out[0][100]
}

#[test]
fn the_option_command_decides_whether_an_armed_track_hears_its_input() {
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let track = e.session_mut().track_mut(t).unwrap();
    track.mixer.record_arm = true;
    track.mixer.input = Route::Hardware("In 1".into());
    assert!(stopped_block(&e).abs() < 1e-6, "off by default: arming alone is silent");
    let on = e.execute("options.monitor_record_enabled_input", &json!({})).unwrap();
    assert_eq!(on["value"], json!(true), "toggles on when no value is given");
    assert!(stopped_block(&e) > 0.1, "on: the armed track hears its input");
    e.execute("options.monitor_record_enabled_input", &json!({"value": false})).unwrap();
    assert!(stopped_block(&e).abs() < 1e-6, "off again: silent");
}

#[test]
fn undo_and_redo_of_another_edit_leave_the_option_as_it_is() {
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let track = e.session_mut().track_mut(t).unwrap();
    track.mixer.record_arm = true;
    track.mixer.input = Route::Hardware("In 1".into());
    e.execute("options.monitor_record_enabled_input", &json!({"value": true})).unwrap();
    // An undoable edit made while the option is on keeps it on in its history snapshots.
    e.execute("mix.volume", &json!({"track": t.0, "db": -1.0})).unwrap();
    e.execute("options.monitor_record_enabled_input", &json!({"value": false})).unwrap();
    assert!(e.undo());
    assert!(stopped_block(&e).abs() < 1e-6, "undo does not turn the option back on");
    // A redo entry made while the option is on keeps it on too.
    assert!(e.redo());
    e.execute("options.monitor_record_enabled_input", &json!({"value": true})).unwrap();
    assert!(e.undo());
    e.execute("options.monitor_record_enabled_input", &json!({"value": false})).unwrap();
    assert!(e.redo());
    assert!(stopped_block(&e).abs() < 1e-6, "redo does not turn the option back on");
}
