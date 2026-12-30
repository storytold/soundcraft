use egui::accesskit::{Live, NodeId, Role};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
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

fn harness(mut app: SoundApp) -> Harness<'static, SoundApp> {
    menus::invoke_menu(&mut app, "window.beat_detective", "Event > Beat Detective");
    Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    )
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
    click(&mut h, "Analyze");
    assert_eq!(shown(&h), quarters);
}
