//! A plugin that reports its own values while it loads, with its window closed, doesn't replace
//! the values stored in the session. On the process main thread (`harness = false`): the CLAP
//! host hands a plugin's reports over only there.
#[path = "../../clap-host/tests/common/mod.rs"]
mod clap;
#[path = "../../vst3-host/tests/common/fixture.rs"]
mod vst3;

use egui_kittest::Harness;
use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::Insert;
use soundcraft_ui_egui::{Services, SoundApp};

fn main() {
    // nextest lists custom-harness tests with `--list`; each binary here is one test.
    if std::env::args().any(|a| a == "--list") {
        println!("plugin_reports: test");
        return;
    }
    clap::fixture_dir();
    vst3::fixture_dir();
    let gain = soundcraft_vst3_host::cached().unwrap().into_iter().find(|d| d.name == "Fixture Gain").unwrap().id;
    for (id, kind, param) in [
        (gain.as_str(), "audio", "7"),
        ("clap:org.soundcraft.test.reporter", "audio", "7"),
        ("clap:org.soundcraft.test.reporter-synth", "instrument", "12"),
    ] {
        for slider_first in [false, true] {
            reports_while_loading_leave_the_stored_value(id, kind, param, slider_first);
        }
    }
    for (id, kind, param) in [("clap:org.soundcraft.test.reporter", "audio", "7"), ("clap:org.soundcraft.test.reporter-synth", "instrument", "12")] {
        for closed_again in [false, true] {
            a_window_opened_before_the_first_play_leaves_the_stored_value(id, kind, param, closed_again);
        }
    }
    a_value_that_moves_with_one_set_before_the_first_play_is_stored();
    println!("plugin_reports: ok");
}

/// A CLAP plugin hands over its start values with the first block, long after its window opened.
fn a_window_opened_before_the_first_play_leaves_the_stored_value(id: &str, kind: &str, param: &str, closed_again: bool) {
    let (mut h, _dir) = saved_and_opened(id, kind, param);
    let opened = h.state().engine.session_arc();
    settle(&mut h);
    let track = h.state().engine.session().tracks[0].id;
    let slot = if kind == "instrument" { soundcraft_mix::INSTRUMENT_SLOT } else { 0 };
    h.state().player().unwrap().open_editor(track, slot).unwrap();
    for _ in 0..3 {
        settle(&mut h);
    }
    if closed_again {
        h.state().player().unwrap().close_editor(track, slot);
        settle(&mut h);
    }
    h.state().player().unwrap().play(0, None, None);
    settle(&mut h);
    assert!(h.state().player().unwrap().position() > 0, "it plays");
    assert_eq!(values(&h, param), vec![Some(0.5)], "{id}: playing with its window open keeps the stored value");
    let changed = changes(&opened, h.state().engine.session());
    assert!(!h.state().engine.is_dirty(), "{id}: playing a song is not a change, closed again: {closed_again}, {changed:#?}");

    // Not every plugin says what was changed in its window, so with another audio device this one may have been.
    h.state_mut().reconnect_audio();
    assert!(h.state().engine.is_dirty(), "{id}: what may have been changed in its window asks to be saved");
}

/// What differs between two sessions, for a message: the lines only one of them has.
fn changes(before: &soundcraft_model::Session, now: &soundcraft_model::Session) -> Vec<String> {
    let lines = |s| serde_json::to_string_pretty(s).unwrap().lines().map(str::to_string).collect::<Vec<_>>();
    let (before, now) = (lines(before), lines(now));
    let gone = before.iter().filter(|l| !now.contains(l)).map(|l| format!("- {}", l.trim()));
    let new = now.iter().filter(|l| !before.contains(l)).map(|l| format!("+ {}", l.trim()));
    gone.chain(new).collect()
}

/// "Mode" is set in SoundCraft's own panel right after opening, and moves the gain once a block runs.
fn a_value_that_moves_with_one_set_before_the_first_play_is_stored() {
    let (mut h, _dir) = saved_and_opened("clap:org.soundcraft.test.reporter", "audio", "7");
    settle(&mut h);
    let track = h.state().engine.session().tracks[0].id;
    h.state_mut().run("mix.insert_param", json!({"track": "A", "slot": "a", "param": "3", "value": 1.0})).unwrap();
    h.state().player().unwrap().value_set(track, 0);
    for _ in 0..3 {
        settle(&mut h);
    }
    assert_eq!(values(&h, "7"), vec![Some(0.5)], "stopped, nothing moved yet");
    h.state().player().unwrap().play(0, None, None);
    settle(&mut h);
    assert_eq!(values(&h, "7"), vec![Some(0.25)], "what moved with it is stored, what it loaded with is not");
}

/// A song with `id` on its one track and 0.5 stored for `param`, saved and opened again.
fn saved_and_opened(id: &str, kind: &str, param: &str) -> (Harness<'static, SoundApp>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = json!({"path": dir.path().join("song.scraft").to_string_lossy()});
    let mut e = Engine::default();
    let slot = if kind == "instrument" {
        e.execute("track.new", &json!({"name": "A", "kind": kind, "instrument": id})).unwrap();
        "instrument"
    } else {
        e.execute("track.new", &json!({"name": "A", "kind": kind, "format": "stereo"})).unwrap();
        e.execute("mix.insert", &json!({"track": "A", "slot": "a", "plugin": id})).unwrap();
        "a"
    };
    e.execute("mix.insert_param", &json!({"track": "A", "slot": slot, "param": param, "value": 0.5})).unwrap();
    e.execute("session.save_as", &path).unwrap();

    let mut e = Engine::default();
    e.execute("session.open", &path).unwrap();
    // On the silent clock throughout: a device that answers late would bring a new player, which
    // makes the plugins again, in the middle of this.
    let (never, answer) = std::sync::mpsc::channel();
    std::mem::forget(never);
    let player = soundcraft_playback::Player::waiting_for_output(e.session_arc(), answer);
    let h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.raw_input_hook(&ui.ctx().clone(), &mut egui::RawInput::default());
            app.logic(&ui.ctx().clone());
        },
        SoundApp::new(e, Some(player), Services::default()),
    );
    (h, dir)
}

fn reports_while_loading_leave_the_stored_value(id: &str, kind: &str, param: &str, slider_first: bool) {
    let (mut h, _dir) = saved_and_opened(id, kind, param);
    if slider_first {
        // Another of its values set while stopped, a while before the first block.
        settle(&mut h);
        let track = h.state().engine.session().tracks[0].id;
        let slot = if kind == "instrument" { soundcraft_mix::INSTRUMENT_SLOT } else { 0 };
        h.state().player().unwrap().value_set(track, slot);
        settle(&mut h);
        settle(&mut h);
    }
    // CLAP plugins report from `process`, so the instance has to play.
    h.state().player().unwrap().play(0, None, None);
    settle(&mut h);
    assert_eq!(running(&h), 1, "{id}: the plugin is loaded");
    let played = h.state().player().unwrap().position();
    assert!(played > 0, "it plays");
    assert_eq!(values(&h, param), vec![Some(0.5)], "{id}: opening the song keeps the stored value");
    assert!(!h.state().engine.is_dirty(), "{id}: opening a song is not a change");

    h.state_mut().run("track.duplicate", json!({"tracks": ["A"]})).unwrap();
    settle(&mut h);
    assert_eq!(running(&h), 2, "{id}: the copy's plugin is loaded too");
    assert!(h.state().player().unwrap().position() > played, "it plays on");
    assert_eq!(values(&h, param), vec![Some(0.5); 2], "{id}: a duplicated track keeps it too");
}

fn settle(h: &mut Harness<'_, SoundApp>) {
    for _ in 0..15 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.run_steps(1);
    }
}

/// How many tracks have a live instance of the plugin.
fn running(h: &Harness<'_, SoundApp>) -> usize {
    let player = h.state().player().unwrap();
    let tracks = &h.state().engine.session().tracks;
    tracks.iter().filter(|t| player.has_editor(t.id, 0) || player.has_editor(t.id, soundcraft_mix::INSTRUMENT_SLOT)).count()
}

/// What the session stores for `param` on each track.
fn values(h: &Harness<'_, SoundApp>, param: &str) -> Vec<Option<f32>> {
    let stored = |i: &Insert| i.params.get(param).copied();
    let tracks = &h.state().engine.session().tracks;
    tracks.iter().map(|t| t.instrument.as_ref().or(t.mixer.inserts[0].as_ref()).and_then(stored)).collect()
}
