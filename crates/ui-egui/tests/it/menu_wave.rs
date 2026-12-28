//! View and Options entries that were only stored before: what each now shows or does.

use egui::{Event, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_model::MarkerKind;
use soundcraft_ui_egui::{Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1500.0, 950.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    h
}

fn on(h: &mut Harness<'_, SoundApp>, id: &str) {
    h.state_mut().run(id, json!({"value": true})).unwrap();
    h.run_steps(3);
}

fn texts(h: &Harness<'_, SoundApp>) -> Vec<String> {
    let text = |s: &egui::epaint::ClippedShape| match &s.shape {
        egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
        _ => None,
    };
    h.output().shapes.iter().filter_map(text).collect()
}

fn hatched(h: &Harness<'_, SoundApp>) -> bool {
    let red = egui::Color32::from_rgb(235, 70, 70);
    h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::LineSegment { stroke, .. } if stroke.color == red))
}

fn press(h: &mut Harness<'_, SoundApp>, pos: Pos2, pressed: bool, modifiers: Modifiers) {
    h.hover_at(pos);
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers });
    h.run_steps(2);
}

/// Where the first clip of `name` can be grabbed, and its next clip's start.
fn clip_at(h: &Harness<'_, SoundApp>, name: &str) -> (Pos2, f32) {
    let s = h.state().engine.session();
    let track = s.tracks.iter().find(|t| t.name == name).unwrap();
    let row = h.state().edit_layout.rows.iter().find(|r| r.0 == track.id.0).unwrap().1;
    let tl = h.state().edit_layout.timeline;
    let x = |at: i64| tl[0] + ((at - s.edit.zoom.scroll) as f64 / s.edit.zoom.samples_per_px) as f32;
    let clips = track.clips();
    (pos2(x(clips[0].start) + 40.0, row[1] + (row[3] - row[1]) * 0.8), x(clips[1].start) - x(clips[0].start))
}

#[test]
fn a_dragged_clip_says_what_it_does_and_what_it_covers() {
    let mut h = harness();
    h.state_mut().run("view.zoom_fit", json!({})).unwrap();
    h.run_steps(4);
    let (at, next) = clip_at(&h, "Bass");
    for shown in [false, true] {
        for id in ["view.clip_overwrite_indicator", "view.clip_copy_move_indicators"] {
            h.state_mut().run(id, json!({"value": shown})).unwrap();
        }
        press(&mut h, at, true, Modifiers::NONE);
        for k in 1..=6 {
            h.hover_at(at + vec2(next * 0.5 * k as f32 / 6.0, 0.0));
            h.run_steps(1);
        }
        assert_eq!(texts(&h).iter().any(|t| t == "→ Move"), shown);
        assert_eq!(hatched(&h), shown, "the next clip is partly covered");
        h.event(Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
        h.run_steps(2);
        press(&mut h, at, false, Modifiers::NONE);
    }
}

#[test]
fn an_expanded_send_has_its_controls_on_every_strip_that_uses_it() {
    let mut h = harness();
    h.state_mut().run("window.mix", json!({})).unwrap();
    h.run_steps(4);
    assert!(h.query_by_label("Send level, Send A for Keys").is_none());
    on(&mut h, "view.expanded_send_a");
    let keys = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").unwrap().id;
    let send = |h: &Harness<'_, SoundApp>| {
        h.state().engine.session().track(keys).unwrap().mixer.sends[0].as_ref().map(|s| (s.mute, s.pre_fader, s.level_db)).unwrap()
    };
    let before = send(&h);
    h.get_by_label("Mute send, Send A for Keys").click();
    h.run_steps(3);
    h.get_by_label("Pre-fader, Send A for Keys").click();
    h.run_steps(3);
    assert_eq!(send(&h), (!before.0, !before.1, before.2));
    let bar = h.get_by_label("Send level, Send A for Keys").rect();
    press(&mut h, bar.center(), true, Modifiers::NONE);
    for k in 1..=10 {
        h.hover_at(bar.center() + vec2(k as f32 * 2.0, 0.0));
        h.run_steps(1);
    }
    press(&mut h, bar.center() + vec2(20.0, 0.0), false, Modifiers::NONE);
    assert!(send(&h).2 > before.2 + 3.0, "{} from {}", send(&h).2, before.2);
    h.state_mut().run("view.expanded_sends_none", json!({})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Send level, Send A for Keys").is_none());
}

#[test]
fn a_new_marker_goes_on_the_selected_track_when_asked_to() {
    let mut h = harness();
    let bass = h.state().engine.session().tracks.iter().find(|t| t.name == "Bass").unwrap().id;
    h.state_mut().run("edit.select", json!({"tracks": [bass.0], "start": 48_000, "end": 48_000})).unwrap();
    let last = |h: &Harness<'_, SoundApp>| h.state().engine.session().markers.iter().max_by_key(|m| m.id).unwrap().track;
    h.state_mut().run("markers.add", json!({})).unwrap();
    assert_eq!(last(&h), None);
    on(&mut h, "options.marker_target_follows_selection");
    h.state_mut().run("markers.add", json!({})).unwrap();
    assert_eq!(last(&h), Some(bass));
    h.state_mut().run("markers.add", json!({"ruler": 1})).unwrap();
    assert_eq!(last(&h), None, "a ruler asked for has it");
    // And so does the dialog Enter opens.
    let app = h.state_mut();
    app.dialogs.open_new_marker(&app.engine, MarkerKind::Marker, None, 1);
    h.run_steps(4);
    h.get_by_label("OK").click();
    h.run_steps(4);
    assert_eq!(last(&h), Some(bass));
}

#[test]
fn in_spot_mode_a_click_can_put_a_clip_at_the_playhead() {
    let mut h = harness();
    h.state_mut().run("view.zoom_fit", json!({})).unwrap();
    h.state_mut().run("edit.mode", json!({"mode": "spot"})).unwrap();
    on(&mut h, "options.auto_spot_clips");
    h.state_mut().run("transport.locate", json!({"at": 12_345})).unwrap();
    h.run_steps(4);
    let (at, _) = clip_at(&h, "Bass");
    let id = h.state().engine.session().tracks.iter().find(|t| t.name == "Bass").unwrap().clips()[0].id;
    press(&mut h, at, true, Modifiers::NONE);
    press(&mut h, at, false, Modifiers::NONE);
    h.run_steps(20);
    assert_eq!(h.state().dialogs.open_name(), None);
    assert_eq!(h.state().engine.session().find_clip(id).unwrap().1.start, 12_345);
}
