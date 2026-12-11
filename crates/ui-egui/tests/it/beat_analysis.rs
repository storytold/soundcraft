use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::Queryable};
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
    h.event(Event::Text(text.into()));
    h.run_steps(2);
}

fn clip_starts(h: &Harness<'_, SoundApp>, track: TrackId) -> Vec<Samples> {
    h.state().engine.session().track(track).unwrap().clips().iter().map(|clip| clip.start).collect()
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

    menus::invoke_menu(&mut app, "window.beat_detective", "Event > Beat Detective");
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    select(&mut h, track, first);
    click(&mut h, "Capture Selection");
    select(&mut h, track, later);
    click(&mut h, "Analyze");
    assert_eq!(h.state().ops.beat_result, first_result.to_string());
    let original = clip_starts(&h, track);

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
