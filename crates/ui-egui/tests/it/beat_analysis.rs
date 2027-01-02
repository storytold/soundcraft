use egui::accesskit::{Live, NodeId, Role};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness, HarnessBuilder,
    kittest::{NodeT, Queryable},
};
use serde_json::{Value, json};
use soundcraft_model::TrackId;
use soundcraft_time::Samples;
use soundcraft_ui_egui::{Services, SoundApp, menus};

type Bounds = (Samples, Samples);

fn analyze(app: &mut SoundApp, track: TrackId, (start, end): Bounds) -> Value {
    app.run("event.beat_detective", json!({"tracks": [track.0], "start": start, "end": end})).unwrap()
}

fn select(h: &mut Harness<'_, SoundApp>, track: TrackId, (start, end): Bounds) {
    h.state_mut().run("edit.select", json!({"tracks": [track.0], "start": start, "end": end, "exact": true})).unwrap();
    h.run_steps(2);
}

fn click(h: &mut Harness<'_, SoundApp>, label: &str) {
    h.get_by_role_and_label(Role::Button, label).click();
    h.run_steps(2);
}

fn retype(h: &mut Harness<'_, SoundApp>, label: &str, text: &str) {
    h.get_by_role_and_label(Role::TextInput, label).focus();
    h.run_steps(1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(1);
    if text.is_empty() {
        h.key_press(Key::Backspace);
    } else {
        h.event(Event::Text(text.into()));
    }
    h.run_steps(2);
}

fn clip_starts(h: &Harness<'_, SoundApp>, track: TrackId) -> Vec<Samples> {
    h.state().engine.session().track(track).unwrap().clips().iter().map(|clip| clip.start).collect()
}

fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    beat_harness(app, Harness::builder())
}

fn beat_harness(mut app: SoundApp, builder: HarnessBuilder<SoundApp>) -> Harness<'static, SoundApp> {
    menus::invoke_menu(&mut app, "window.beat_detective", "Event > Beat Detective");
    builder.with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    )
}

fn right_arrow(pressed: bool, repeat: bool) -> Event {
    Event::Key { key: Key::ArrowRight, physical_key: None, pressed, repeat, modifiers: Modifiers::NONE }
}

#[test]
fn leaving_an_unchanged_live_field_keeps_results_received_after_typing() {
    for key in [Key::Enter, Key::Tab] {
        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mut h = harness(app);
        h.run_steps(3);
        h.state_mut().ops.beat_result = "stale".into();
        retype(&mut h, "Start", "200");
        assert!(h.state().ops.beat_result.is_empty());
        h.state_mut().ops.beat_result = "new result".into();
        h.key_press(key);
        h.run_steps(3);
        assert_eq!(h.state().ops.beat_result, "new result", "{key:?} must leave a fresh result intact");
    }
}

#[test]
fn sensitivity_steps_in_hundredths_and_enter_returns_space_to_the_transport() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ops.beat_sensitivity = 0.5;
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_role_and_label(Role::SpinButton, "Sensitivity").focus();
    h.run_steps(2);
    h.key_press(Key::ArrowUp);
    h.run_steps(2);
    assert!((h.state().ops.beat_sensitivity - 0.51).abs() < 0.001);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(1);
    h.event(Event::Text("0.65".into()));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert!((h.state().ops.beat_sensitivity - 0.65).abs() < 0.001);
    h.key_press(Key::Space);
    h.run_steps(2);
    assert!(h.state().is_playing(), "Space after entering Sensitivity starts playback");
}

#[test]
fn changing_sensitivity_or_subdivision_clears_old_beat_analysis_results() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ops.beat_sensitivity = 0.5;
    let mut h = harness(app);
    h.run_steps(3);

    h.state_mut().ops.beat_result = "previous analysis".into();
    h.get_by_role_and_label(Role::SpinButton, "Sensitivity").focus();
    h.run_steps(2);
    h.key_press(Key::ArrowUp);
    h.run_steps(2);
    assert!(h.state().ops.beat_result.is_empty(), "changing Sensitivity clears stale results");

    h.state_mut().ops.beat_result = "previous analysis".into();
    h.get_by_role_and_label(Role::ComboBox, "Subdivision").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::ListBoxOption, "1/4 note").click();
    h.run_steps(3);
    assert!(h.state().ops.beat_result.is_empty(), "changing Subdivision clears stale results");
}

fn capture_with_keyboard(h: &mut Harness<'_, SoundApp>) {
    h.get_by_role_and_label(Role::Button, "Capture Selection").focus();
    h.step();
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Capture Selection").accesskit_node().is_focused());
}

fn polite_capture(h: &Harness<'_, SoundApp>, text: &str) -> Option<NodeId> {
    let mut pending = vec![h.root().accesskit_node()];
    let mut found = None;
    while let Some(node) = pending.pop() {
        pending.extend(node.children());
        let data = node.data();
        if data.live() == Some(Live::Polite) && data.label() == Some(text) {
            assert_eq!(node.role(), Role::Label);
            assert!(found.replace(node.locate().0).is_none(), "capture has at most one polite announcement");
        }
    }
    found
}

#[test]
fn captured_range_announces_with_focus_and_enforces_the_duration_limit() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
    let track = app.engine.session().tracks[0].id;
    let limit = app.engine.session().sample_rate.samples(20.0 * 60.0);
    let mut h = harness(app);
    let start = 100;
    let end = start + limit;
    select(&mut h, track, (start, end));
    assert!(h.get_by_role_and_label(Role::Button, "Analyze").accesskit_node().data().is_disabled());

    let valid = format!("Captured analysis range from {start} to {end} samples.");
    assert_eq!(polite_capture(&h, &valid), None);
    capture_with_keyboard(&mut h);
    let announced = polite_capture(&h, &valid).expect("capture announces both bounds");
    for label in ["Analyze", "Apply"] {
        assert!(!h.get_by_role_and_label(Role::Button, label).accesskit_node().data().is_disabled());
    }
    for _ in 0..3 {
        h.step();
        assert_eq!(polite_capture(&h, &valid), Some(announced));
        assert!(h.get_by_role_and_label(Role::Button, "Capture Selection").accesskit_node().is_focused());
    }

    capture_with_keyboard(&mut h);
    let repeated = polite_capture(&h, &valid).expect("capturing the same range again announces it");
    assert_ne!(repeated, announced, "an unchanged message needs a new live node to be announced");

    select(&mut h, track, (start, end + 1));
    capture_with_keyboard(&mut h);
    let invalid = "Analyze at most 20 minutes at a time.";
    assert_eq!(polite_capture(&h, &valid), None);
    let refused = polite_capture(&h, invalid).expect("an invalid capture is announced");
    assert_ne!(refused, repeated);
    for label in ["Analyze", "Apply"] {
        assert!(h.get_by_role_and_label(Role::Button, label).accesskit_node().data().is_disabled());
    }

    retype(&mut h, "Start", "-100");
    retype(&mut h, "End", "500");
    h.get_by_label("The start cannot be negative.");
    assert!(h.get_by_role_and_label(Role::Button, "Analyze").accesskit_node().data().is_disabled());
}

#[test]
fn beat_analysis_uses_captured_edited_and_recaptured_bounds() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap();
    let track = kick.id;
    let start = kick.clips()[0].start;
    let clip_spans: Vec<_> = kick.clips().iter().map(|clip| (clip.start, clip.end())).collect();
    let second = 48_000;
    let first = (start, start + 8 * second);
    let edited = (start + 2 * second, start + 6 * second);
    let later = (start + 10 * second, start + 18 * second);
    let first_result = analyze(&mut app, track, first);
    let edited_result = analyze(&mut app, track, edited);
    let later_result = analyze(&mut app, track, later);
    assert!(first_result["count"].as_u64().unwrap() > 4);
    assert!(edited_result["count"].as_u64().unwrap() > 0);
    assert!(later_result["count"].as_u64().unwrap() > 0);
    assert_ne!(first_result["beats"], later_result["beats"]);
    assert_ne!(first_result["beats"], edited_result["beats"]);

    app.run("edit.select", json!({"tracks": [track.0], "start": first.0, "end": first.1, "exact": true})).unwrap();
    let mut h = harness(app);
    assert!(!h.get_by_role_and_label(Role::Button, "Analyze").accesskit_node().data().is_disabled());
    select(&mut h, track, later);
    click(&mut h, "Analyze");
    assert_eq!(h.state().ops.beat_result, first_result.to_string());
    let original = clip_starts(&h, track);

    retype(&mut h, "Start", "");
    retype(&mut h, "End", "");
    for _ in 0..2 {
        menus::invoke_menu(h.state_mut(), "window.beat_detective", "Event > Beat Detective");
        h.run_steps(2);
    }
    for label in ["Start", "End"] {
        assert!(h.get_by_role_and_label(Role::TextInput, label).value().is_none_or(|value| value.is_empty()));
    }
    assert!(h.get_by_role_and_label(Role::Button, "Analyze").accesskit_node().data().is_disabled());

    retype(&mut h, "Start", &edited.1.to_string());
    retype(&mut h, "End", &edited.0.to_string());
    h.get_by_label("Enter a start and an end in samples, with the end after the start.");
    click(&mut h, "Analyze");
    click(&mut h, "Apply");
    assert!(h.state().ops.beat_result.is_empty());
    assert_eq!(clip_starts(&h, track), original);

    retype(&mut h, "Start", &edited.0.to_string());
    retype(&mut h, "End", &edited.1.to_string());
    click(&mut h, "Analyze");
    assert_eq!(h.state().ops.beat_result, edited_result.to_string());
    click(&mut h, "Apply");
    let cuts = clip_starts(&h, track);
    assert!(cuts.len() > original.len());
    let mut expected = original.clone();
    expected.extend(
        edited_result["beats"]
            .as_array()
            .unwrap()
            .iter()
            .map(|beat| beat.as_i64().unwrap())
            .filter(|at| clip_spans.iter().any(|(start, end)| start < at && at < end)),
    );
    expected.sort_unstable();
    expected.dedup();
    assert_eq!(cuts, expected);
    assert_eq!(h.state().engine.session().edit.selection.start, later.0);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(clip_starts(&h, track), original);

    select(&mut h, track, later);
    click(&mut h, "Capture Selection");
    select(&mut h, track, first);
    click(&mut h, "Analyze");
    assert_eq!(h.state().ops.beat_result, later_result.to_string());

    h.state_mut().run("session.new", json!({})).unwrap();
    h.run_steps(2);
    assert!(h.state().ops.beat_result.is_empty());
    h.get_by_label("Enter a start and an end in samples, with the end after the start.");
}

#[test]
fn beat_analysis_can_apply_tempo_without_separating_clips() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap();
    let track = kick.id;
    let start = kick.clips()[0].start;
    app.engine.session_mut().tempo.set_tempo(0, 60.0).unwrap();
    app.run("edit.select", json!({"tracks": [track.0], "start": start, "end": start + 8 * 48_000, "exact": true})).unwrap();
    let mut h = harness(app);
    h.run_steps(2);
    let original_tempo = h.state().engine.session().tempo.tempos().to_vec();
    let original_clips = clip_starts(&h, track);
    let original_history = h.state().engine.undo_history();
    for label in ["Separate clips at detected beats", "Set the session tempo from the beats"] {
        h.get_by_role_and_label(Role::CheckBox, label).click();
        h.run_steps(2);
    }
    assert!(!h.state().ops.beat_separate && h.state().ops.beat_set_tempo);
    click(&mut h, "Apply");

    let result: Value = serde_json::from_str(&h.state().ops.beat_result).unwrap();
    let tempo = h.state().engine.session().tempo.tempos();
    assert_ne!(tempo, original_tempo);
    assert_eq!(tempo.last().unwrap().bpm, result["bpm"].as_f64().unwrap());
    assert_eq!(result["separated"], 0);
    assert_eq!(clip_starts(&h, track), original_clips);
    assert_eq!(h.state().engine.undo_history().len(), original_history.len() + 1);

    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(h.state().engine.session().tempo.tempos(), original_tempo);
    assert_eq!(h.state().engine.undo_history(), original_history);
}

#[test]
fn beat_analysis_refreshes_and_applies_the_edited_preview() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap();
    let track = kick.id;
    let clip = kick.clips()[0].range();
    let original_ranges: Vec<_> = kick.clips().iter().map(|c| c.range()).collect();
    let bounds = (clip.start, clip.start + 8 * 48_000);
    app.run("edit.select", json!({"tracks": [track.0], "start": bounds.0, "end": bounds.1, "exact": true})).unwrap();
    let mut h = beat_harness(app, Harness::builder().with_step_dt(1.0 / 32.0));
    h.run_steps(2);
    let original = clip_starts(&h, track);
    click(&mut h, "Analyze");
    let analysis: Value = serde_json::from_str(&h.state().ops.beat_result).unwrap();
    let beat = analysis["beats"]
        .as_array()
        .unwrap()
        .iter()
        .take(12)
        .map(|beat| beat.as_i64().unwrap())
        .find(|&at| original_ranges.iter().any(|r| r.start < at && at < r.end))
        .expect("the first page contains a cut inside a clip");
    let label = format!("Edit point at sample {beat}");
    h.get_by_label(&label).click();
    h.run_steps(2);
    click(&mut h, "Remove edit point");
    assert!(h.query_by_label(&label).is_none());
    assert_eq!(clip_starts(&h, track), original, "analyzing and editing the preview do not cut audio");

    let old = h.state().ops.beat_sensitivity;
    h.get_by_role_and_label(Role::Slider, "Sensitivity").focus();
    // AccessKit gives the rail focus first. The next pass installs its horizontal-arrow focus lock.
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Slider, "Sensitivity").is_focused());
    h.event(right_arrow(true, false));
    h.step();
    assert!(h.get_by_role_and_label(Role::Slider, "Sensitivity").is_focused());
    assert!(h.state().ops.beat_sensitivity > old);
    assert!(h.state().ops.beat_result.is_empty(), "holding the slider key clears the old result and does not analyze");
    let first_step = h.state().ops.beat_sensitivity;
    h.event(right_arrow(true, true));
    h.step();
    assert!(h.get_by_role_and_label(Role::Slider, "Sensitivity").is_focused());
    assert!(h.state().ops.beat_sensitivity > first_step);
    assert!(h.state().ops.beat_result.is_empty(), "a repeat does not analyze either");
    assert!(h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().data().is_disabled());
    h.event(right_arrow(false, false));
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().data().is_disabled());
    assert!(h.state().ops.beat_result.is_empty());
    h.run_steps(5);
    let sensitivity = h.state().ops.beat_sensitivity;
    let expected_detection = h
        .state_mut()
        .run("event.beat_detective", json!({"tracks": [track.0], "start": bounds.0, "end": bounds.1, "sensitivity": sensitivity}))
        .unwrap();
    assert_eq!(h.state().ops.beat_result, expected_detection.to_string());
    assert!(h.query_by_label(&label).is_none(), "a removed point stays removed on refresh");

    let mut expected = original.clone();
    expected.extend(
        expected_detection["beats"]
            .as_array()
            .unwrap()
            .iter()
            .map(|beat| beat.as_i64().unwrap())
            .filter(|&at| at != beat && original_ranges.iter().any(|r| r.start < at && at < r.end)),
    );
    expected.sort_unstable();
    expected.dedup();
    click(&mut h, "Apply");
    assert_eq!(clip_starts(&h, track), expected);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(clip_starts(&h, track), original);
}

#[test]
fn beat_analysis_coalesces_separate_sensitivity_taps() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap();
    let start = kick.clips()[0].start;
    let track = kick.id;
    app.run("edit.select", json!({"tracks": [track.0], "start": start, "end": start + 8 * 48_000, "exact": true})).unwrap();
    let mut h = beat_harness(app, Harness::builder().with_step_dt(1.0 / 32.0));
    click(&mut h, "Analyze");
    h.get_by_role_and_label(Role::Slider, "Sensitivity").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Slider, "Sensitivity").is_focused());

    let blocked = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().data().is_disabled();
    let tap = |h: &mut Harness<'_, SoundApp>| {
        h.event(right_arrow(true, false));
        h.event(right_arrow(false, false));
        h.step();
    };
    let start_value = h.state().ops.beat_sensitivity;
    tap(&mut h);
    assert!(h.state().ops.beat_sensitivity > start_value);
    assert!(blocked(&h));
    h.run_steps(6);
    assert!(!blocked(&h), "one tap refreshes after the quiet period");

    tap(&mut h);
    let first_value = h.state().ops.beat_sensitivity;
    assert!(blocked(&h));
    h.step();
    tap(&mut h);
    assert!(h.state().ops.beat_sensitivity > first_value);
    h.run_steps(3);
    assert!(blocked(&h), "the first tap's deadline cannot refresh the second tap's preview");
    h.run_steps(3);
    assert!(!blocked(&h), "the preview refreshes after the last release");

    tap(&mut h);
    assert!(blocked(&h));
    h.run_steps(3);
    // The Close action is the fifth frame after the change, when the keyboard refresh is due.
    h.get_by_role_and_label(Role::Button, "Close window").click_accesskit();
    h.step();
    assert!(!h.state().ui.show_beat_detective);
    h.run_steps(6);
    menus::invoke_menu(h.state_mut(), "window.beat_detective", "Event > Beat Detective");
    h.run_steps(2);
    assert!(blocked(&h), "reopening does not run or reuse the canceled refresh");
    click(&mut h, "Analyze");
    assert!(!blocked(&h), "explicit Analyze refreshes immediately");
}

#[test]
fn reopening_fills_the_range_when_the_first_open_had_no_valid_selection() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
    let track = app.engine.session().tracks[0].id;
    let mut h = harness(app);
    h.run_steps(2);
    let start = h.get_by_role_and_label(Role::TextInput, "Start");
    assert!(start.value().is_none_or(|value| value.is_empty()));

    select(&mut h, track, (100, 4_100));
    h.state_mut().ui.show_beat_detective = false;
    h.run_steps(2);
    menus::invoke_menu(h.state_mut(), "window.beat_detective", "Event > Beat Detective");
    h.run_steps(2);
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Start").value().as_deref(), Some("100"));
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "End").value().as_deref(), Some("4100"));
    assert!(!h.get_by_role_and_label(Role::Button, "Analyze").accesskit_node().data().is_disabled());
}

#[test]
fn manual_clear_is_preserved_when_the_window_reopens() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
    let track = app.engine.session().tracks[0].id;
    let mut h = harness(app);
    h.run_steps(2);
    for label in ["Start", "End"] {
        assert!(h.get_by_role_and_label(Role::TextInput, label).value().is_none_or(|value| value.is_empty()));
    }
    select(&mut h, track, (100, 200));
    retype(&mut h, "Start", "150");
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Start").value().as_deref(), Some("150"));
    retype(&mut h, "Start", "");
    retype(&mut h, "End", "");
    h.state_mut().ui.show_beat_detective = false;
    h.run_steps(2);
    select(&mut h, track, (300, 400));
    menus::invoke_menu(h.state_mut(), "window.beat_detective", "Event > Beat Detective");
    h.run_steps(2);
    for label in ["Start", "End"] {
        assert!(h.get_by_role_and_label(Role::TextInput, label).value().is_none_or(|value| value.is_empty()));
    }
    assert!(h.get_by_role_and_label(Role::Button, "Analyze").accesskit_node().data().is_disabled());
}

/// #2295: the note value chosen in the window reaches the analysis, and Every hit leaves it out.
#[test]
fn the_window_analyzes_by_the_subdivision_chosen() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let hats = app.engine.session().track_by_name("Hats").unwrap();
    let (track, start) = (hats.id, hats.clips()[0].start);
    let end = start + 48_000 * 8;
    app.run("edit.select", json!({"tracks": [track.0], "start": start, "end": end, "exact": true})).unwrap();
    let count = |app: &mut SoundApp, p: Value| {
        let mut all = json!({"tracks": [track.0], "start": start, "end": end});
        all.as_object_mut().unwrap().extend(p.as_object().unwrap().clone());
        app.run("event.beat_detective", all).unwrap()["count"].as_u64().unwrap()
    };
    let (every, quarters) = (count(&mut app, json!({})), count(&mut app, json!({"subdivision": "1/4"})));
    assert!(quarters > 0 && quarters < every, "{quarters} of {every}");
    let mut h = harness(app);
    h.run_steps(2);
    let shown = |h: &Harness<'_, SoundApp>| serde_json::from_str::<Value>(&h.state().ops.beat_result).unwrap()["count"].as_u64().unwrap();
    click(&mut h, "Analyze");
    assert_eq!(shown(&h), every);
    h.get_by_role_and_label(Role::ComboBox, "Subdivision").click();
    h.run_steps(2);
    h.get_by_label("1/4 note").click();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().data().is_disabled());
    click(&mut h, "Analyze");
    assert_eq!(shown(&h), quarters);
    assert!(!h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().data().is_disabled());
}

fn disabled(h: &Harness<'_, SoundApp>, label: &str) -> bool {
    h.get_by_role_and_label(Role::Button, label).accesskit_node().data().is_disabled()
}

/// The recording of the demo's kick, which plays at another tempo than the session's 60 BPM, selected.
fn kick_at_another_tempo() -> (SoundApp, TrackId, Bounds) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap();
    let (track, start) = (kick.id, kick.clips()[0].start);
    app.engine.session_mut().tempo.set_tempo(0, 60.0).unwrap();
    let bounds = (start, start + 8 * 48_000);
    app.run("edit.select", json!({"tracks": [track.0], "start": bounds.0, "end": bounds.1, "exact": true})).unwrap();
    (app, track, bounds)
}

#[test]
fn separate_with_set_tempo_cuts_the_window_on_the_new_tempos_lines() {
    let (app, track, bounds) = kick_at_another_tempo();
    let params = |extra: Value| {
        let mut all = json!({"tracks": [track.0], "start": bounds.0, "end": bounds.1, "subdivision": "1/4"});
        all.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        all
    };
    let (mut reference, _, _) = kick_at_another_tempo();
    let on_session_tempo = reference.run("event.beat_detective", params(json!({}))).unwrap()["count"].as_u64().unwrap();
    let applied = reference.run("event.beat_detective", params(json!({"separate": true, "set_tempo": true}))).unwrap();
    assert!(on_session_tempo < applied["count"].as_u64().unwrap(), "the recording's tempo keeps more beats than the session's");
    let expected = clip_starts(&harness(reference), track);

    let mut h = harness(app);
    h.run_steps(2);
    h.get_by_role_and_label(Role::ComboBox, "Subdivision").click();
    h.run_steps(2);
    h.get_by_label("1/4 note").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::CheckBox, "Set the session tempo from the beats").click();
    h.run_steps(2);
    assert!(h.state().ops.beat_separate && h.state().ops.beat_set_tempo);
    click(&mut h, "Analyze");
    let shown = serde_json::from_str::<Value>(&h.state().ops.beat_result).unwrap()["count"].as_u64().unwrap();
    assert_eq!(shown, applied["count"].as_u64().unwrap(), "the preview lists the cuts Apply will make");
    assert_eq!(h.state().engine.session().tempo.tempos().last().unwrap().bpm, 60.0, "Analyze leaves the tempo alone");
    click(&mut h, "Apply");
    assert_eq!(clip_starts(&h, track), expected);

    // Turning Set Tempo off changes the lines the preview was made on.
    let (app, _, _) = kick_at_another_tempo();
    let mut h = harness(app);
    h.run_steps(2);
    h.get_by_role_and_label(Role::ComboBox, "Subdivision").click();
    h.run_steps(2);
    h.get_by_label("1/4 note").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::CheckBox, "Set the session tempo from the beats").click();
    h.run_steps(2);
    click(&mut h, "Analyze");
    assert!(!disabled(&h, "Apply"));
    h.get_by_role_and_label(Role::CheckBox, "Set the session tempo from the beats").click();
    h.run_steps(2);
    assert!(disabled(&h, "Apply"), "a preview made on the new tempo is stale once Set Tempo is off");
}

#[test]
fn analyze_after_moving_the_playhead_keeps_manual_edits() {
    let (app, track, bounds) = kick_at_another_tempo();
    let mut h = harness(app);
    h.run_steps(2);
    click(&mut h, "Analyze");
    let analysis: Value = serde_json::from_str(&h.state().ops.beat_result).unwrap();
    let beat = analysis["beats"][1].as_i64().unwrap();
    let label = format!("Edit point at sample {beat}");
    h.get_by_label(&label).click();
    h.run_steps(2);
    click(&mut h, "Remove edit point");
    assert!(h.query_by_label(&label).is_none());

    h.state_mut().run("transport.locate", json!({"at": bounds.0 + 1_000})).unwrap();
    h.run_steps(2);
    h.get_by_label("Analyze again to edit or apply points for the current range and tracks.");
    click(&mut h, "Analyze");
    assert!(h.query_by_label(&label).is_none(), "the removed point stays removed");
    let before = clip_starts(&h, track);
    click(&mut h, "Apply");
    assert!(before.contains(&beat) || !clip_starts(&h, track).contains(&beat), "the removed point is not cut");
}

#[test]
fn tempo_only_apply_does_not_need_a_current_preview() {
    let (app, _, _) = kick_at_another_tempo();
    let mut h = harness(app);
    h.run_steps(2);
    click(&mut h, "Analyze");
    h.get_by_role_and_label(Role::CheckBox, "Separate clips at detected beats").click();
    h.get_by_role_and_label(Role::CheckBox, "Set the session tempo from the beats").click();
    h.run_steps(2);
    assert!(!h.state().ops.beat_separate && h.state().ops.beat_set_tempo);
    h.state_mut().run("transport.locate", json!({"at": 1_000})).unwrap();
    h.run_steps(2);
    assert!(!disabled(&h, "Apply"), "a preview is not needed to set the tempo");
    click(&mut h, "Apply");
    assert_ne!(h.state().engine.session().tempo.tempos().last().unwrap().bpm, 60.0);
    assert!(!disabled(&h, "Apply"), "the first Apply's revision change does not block the next");
    h.get_by_role_and_label(Role::CheckBox, "Separate clips at detected beats").click();
    h.run_steps(2);
    assert!(disabled(&h, "Apply"), "cutting still needs a current preview");
}

#[test]
fn changing_page_leaves_no_hidden_selection() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let hats = app.engine.session().track_by_name("Hats").unwrap();
    let (track, start) = (hats.id, hats.clips()[0].start);
    app.run("edit.select", json!({"tracks": [track.0], "start": start, "end": start + 8 * 48_000, "exact": true})).unwrap();
    let mut h = harness(app);
    h.run_steps(2);
    click(&mut h, "Analyze");
    let analysis: Value = serde_json::from_str(&h.state().ops.beat_result).unwrap();
    assert!(analysis["count"].as_u64().unwrap() > 12, "the points need a second page");
    let first = analysis["beats"][0].as_i64().unwrap();
    h.get_by_label(&format!("Edit point at sample {first}")).click();
    h.run_steps(2);
    assert!(!disabled(&h, "Remove edit point"));
    click(&mut h, "Next edit-point page");
    assert!(disabled(&h, "Remove edit point") && disabled(&h, "Move edit point"));
    click(&mut h, "Previous edit-point page");
    assert!(disabled(&h, "Remove edit point"), "the selection is not restored");
}

#[test]
fn typing_or_stepping_the_sensitivity_value_refreshes_once_after_the_keys_stop() {
    let (app, _, _) = kick_at_another_tempo();
    let mut h = beat_harness(app, Harness::builder().with_step_dt(1.0 / 32.0));
    h.run_steps(2);
    click(&mut h, "Analyze");
    let value = h.get_by_role_and_label(Role::SpinButton, "Sensitivity");
    value.focus();
    h.run_steps(2);
    let before = h.state().ops.beat_sensitivity;
    for _ in 0..3 {
        h.event(Event::Key { key: Key::ArrowUp, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
        h.event(Event::Key { key: Key::ArrowUp, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
        h.step();
        assert_ne!(h.state().ops.beat_sensitivity, before);
        assert!(disabled(&h, "Apply"));
    }
    h.run_steps(8);
    assert!(!disabled(&h, "Apply"), "an analysis follows the last key");
}

#[test]
fn a_held_up_or_down_key_in_the_sensitivity_value_waits_for_its_release() {
    let (app, _, _) = kick_at_another_tempo();
    let mut h = beat_harness(app, Harness::builder().with_step_dt(1.0 / 32.0));
    h.run_steps(2);
    click(&mut h, "Analyze");
    let value = h.get_by_role_and_label(Role::SpinButton, "Sensitivity");
    value.focus();
    h.run_steps(2);
    let before = h.state().ops.beat_sensitivity;
    let key = |pressed| Event::Key { key: Key::ArrowDown, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    h.event(key(true));
    // The first repeat of a held key can come well after the 150 ms quiet period.
    h.run_steps(16);
    assert_ne!(h.state().ops.beat_sensitivity, before);
    assert!(h.state().ops.beat_result.is_empty(), "no analysis while the key is down, only the old result is cleared");
    assert!(disabled(&h, "Apply"));
    h.event(key(false));
    h.run_steps(8);
    assert!(!disabled(&h, "Apply"), "an analysis follows the release");
}
