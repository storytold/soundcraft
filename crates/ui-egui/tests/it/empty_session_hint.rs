//! An empty session offers the ways to start as named buttons over the timeline. Record on a New Track starts a take
//! on a new record-enabled track, or, when recording can't start (as here, with no audio device), leaves the session
//! as it was, with the reason in the status. With a track the hint is gone.

use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};
use soundcraft_engine::Engine;
use soundcraft_ui_egui::{Services, SoundApp};

fn harness(engine: Engine) -> Harness<'static, SoundApp> {
    let app = SoundApp::new(engine, None, Services::default());
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1600.0, 1000.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    h
}

fn click_record(h: &mut Harness<'static, SoundApp>) {
    let at = h.get_by_role_and_label(Role::Button, "Record on a New Track").rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.run_steps(2);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(2);
    }
    h.run_steps(3);
}

const STARTS: [&str; 3] = ["New Track…", "Import Audio…", "Record on a New Track"];

#[test]
fn an_empty_session_offers_named_ways_to_start_and_a_record_that_cannot_start_leaves_no_track() {
    let mut h = harness(Engine::default());
    assert!(h.state().engine.session().tracks.is_empty());
    for name in STARTS {
        assert!(h.query_by_role_and_label(Role::Button, name).is_some(), "the empty session offers {name} as a button");
    }
    click_record(&mut h);
    // No audio device here: the take can't start, so nothing is left behind and the status says why.
    assert!(!h.state().engine.transport.recording, "this harness has no input to record from");
    assert!(h.state().engine.session().tracks.is_empty(), "a record that can't start leaves no track: {:?}", h.state().ui.status);
    assert!(h.state().ui.status.starts_with("Cannot record"), "the status gives the reason: {}", h.state().ui.status);
    assert!(h.query_by_role_and_label(Role::Button, STARTS[2]).is_some(), "the hint stays to try again");
    assert!(!h.state().engine.can_undo(), "and adds no undo step: {:?}", h.state().engine.undo_label());

    // New Track… adds a track through its dialog's command; with a track the hint is gone.
    h.state_mut().run("track.new", serde_json::json!({})).unwrap();
    h.run_steps(3);
    for name in STARTS {
        assert!(h.query_by_role_and_label(Role::Button, name).is_none(), "with a track the hint is gone ({name})");
    }
}

/// An empty session reached by Undo keeps its Redo list when a record can't start: the attempt is taken back as a
/// cancelled gesture, not undone on top of the history.
#[test]
fn a_record_that_cannot_start_keeps_the_redo_list() {
    let mut h = harness(Engine::default());
    h.state_mut().run("track.new", serde_json::json!({"name": "Guitar"})).unwrap();
    h.state_mut().run("edit.undo", serde_json::json!({})).unwrap();
    h.run_steps(3);
    let redo = h.state().engine.redo_label().map(str::to_string);
    assert!(redo.is_some(), "the undone track is on Redo");
    click_record(&mut h);
    assert!(!h.state().engine.transport.recording, "this harness has no input to record from");
    assert!(h.state().engine.session().tracks.is_empty(), "the attempt leaves no track");
    assert_eq!(h.state().engine.redo_label().map(str::to_string), redo, "Redo still brings the track back");
    assert!(!h.state().engine.can_undo(), "and the attempt adds no undo step: {:?}", h.state().engine.undo_label());
    h.state_mut().run("edit.redo", serde_json::json!({})).unwrap();
    assert_eq!(h.state().engine.session().tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Guitar"]);
}

/// With the Undo history full, the attempt pushes the oldest step out, and taking it back brings that step back.
#[test]
fn a_record_that_cannot_start_keeps_the_oldest_undo_step() {
    let mut h = harness(Engine::default());
    h.state_mut().engine.set_history_limit(4);
    for _ in 0..3 {
        h.state_mut().run("track.new", serde_json::json!({})).unwrap();
        let track = h.state().engine.session().tracks[0].id;
        h.state_mut().run("track.delete", serde_json::json!({"tracks": [track.0]})).unwrap();
    }
    h.run_steps(3);
    let before = h.state().engine.undo_history();
    assert_eq!(before.len(), 4, "the history is full");
    click_record(&mut h);
    assert!(h.state().ui.status.starts_with("Cannot record"), "{}", h.state().ui.status);
    assert_eq!(h.state().engine.undo_history(), before);
    for _ in 0..4 {
        assert!(h.state_mut().engine.undo());
    }
}

#[test]
fn beside_the_hint_a_double_click_still_opens_new_tracks() {
    let mut h = harness(Engine::default());
    let hint = h.get_by_role_and_label(Role::Button, STARTS[0]).rect();
    // In the timeline, left of the hint, at the height of its first button.
    let at = egui::pos2((h.state().edit_layout.timeline[0] + hint.min.x) / 2.0, hint.center().y);
    assert!(at.x < hint.min.x - 40.0, "there is room beside the hint: {hint:?}");
    for _ in 0..2 {
        h.hover_at(at);
        h.drag_at(at);
        h.drop_at(at);
        h.step();
    }
    assert_eq!(h.state().dialogs.open_name(), Some("new_tracks"), "a double-click beside the hint opens New Tracks");
}

#[test]
fn a_session_with_tracks_shows_no_hint() {
    let h = harness(soundcraft_engine::demo::demo_engine());
    assert!(h.query_by_role_and_label(Role::Button, STARTS[2]).is_none(), "the demo session shows no start hint");
}
