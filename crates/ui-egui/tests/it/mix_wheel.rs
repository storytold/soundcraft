//! The mouse wheel over a mixer fader or pan knob (Preferences › Mixing, off by default).

use crate::mix_scrolling::mix;
use egui::accesskit::Role;
use egui::{Event, Modifiers, MouseWheelUnit, Pos2, RawInput, Rect, Vec2, ViewportId, ViewportInfo, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_model::AutoParam;
use soundcraft_ui_egui::SoundApp;
use std::cell::{Cell, RefCell};

const FADER: &str = "Channel 1 level";
const PAN: &str = "Pan (drag; double-click centres)";
/// Tall enough for a whole strip, so the strips scroll only sideways.
const TALL: Vec2 = vec2(1000.0, 1400.0);
/// Too short for a strip, so they scroll up and down too.
const SHORT: Vec2 = vec2(1000.0, 600.0);

type App = Harness<'static, SoundApp>;

fn wheel_mix(size: Vec2, count: usize) -> App {
    let mut h = mix(size, count);
    h.state_mut().run("ui.wheel_controls", json!({"enabled": true})).unwrap();
    h.run_steps(1);
    h
}

fn event(unit: MouseWheelUnit, delta: Vec2, modifiers: Modifiers) -> Event {
    Event::MouseWheel { unit, delta, modifiers, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown }
}

/// One frame with a wheel event in it.
fn turn(h: &mut App, unit: MouseWheelUnit, delta: Vec2, modifiers: Modifiers) {
    h.event(event(unit, delta, modifiers));
    h.step();
}

fn lines(h: &mut App, y: f32) {
    turn(h, MouseWheelUnit::Line, vec2(0.0, y), Modifiers::NONE);
}

/// Lets the wheel rest long enough to end its run.
fn rest(h: &mut App) {
    h.run_steps(40);
}

fn hover(h: &mut App, at: Pos2) {
    h.hover_at(at);
    h.run_steps(2);
}

fn fader_at(h: &App) -> Pos2 {
    h.get_by_role_and_label(Role::Slider, FADER).rect().center()
}

fn pan_at(h: &App) -> Pos2 {
    h.get_all_by_role_and_label(Role::Slider, PAN).next().unwrap().rect().center()
}

fn level(h: &App) -> f32 {
    h.state().engine.session().tracks[0].mixer.volume_db
}

fn pan(h: &App) -> f32 {
    h.state().engine.session().tracks[0].mixer.pan[0]
}

/// The fader and the left pan knob: where each is, its value, and the way it has room to turn (the
/// fader down from 0 dB, the knob up from hard left).
fn controls(h: &App) -> [(Pos2, fn(&App) -> f32, f32); 2] {
    [(fader_at(h), level, -1.0), (pan_at(h), pan, 1.0)]
}

#[test]
fn the_wheel_scrolls_past_a_fader_until_the_setting_is_on() {
    let mut h = mix(SHORT, 1);
    // Scroll the fader into view.
    let top = h.get_by_label("Insert A for Channel 1").rect().center();
    hover(&mut h, top);
    lines(&mut h, -30.0);
    rest(&mut h);
    let at = fader_at(&h);
    let before = level(&h);
    hover(&mut h, at);
    lines(&mut h, 2.0);
    rest(&mut h);
    assert_eq!(level(&h), before, "off by default");
    assert!(fader_at(&h).y > at.y, "the wheel scrolled the strips");

    h.state_mut().run("ui.wheel_controls", json!({"enabled": true})).unwrap();
    hover(&mut h, top);
    lines(&mut h, -30.0);
    rest(&mut h);
    let at = fader_at(&h);
    hover(&mut h, at);
    lines(&mut h, 2.0);
    rest(&mut h);
    assert!(level(&h) > before, "the wheel turned the fader");
    assert_eq!(fader_at(&h), at, "and did not scroll the strips, its smoothed tail included");
}

#[test]
fn a_scroll_that_began_elsewhere_does_not_turn_what_slides_under_the_pointer() {
    let mut h = wheel_mix(SHORT, 1);
    let top = h.get_by_label("Insert A for Channel 1").rect().center();
    hover(&mut h, top);
    lines(&mut h, -30.0);
    rest(&mut h);
    let at = fader_at(&h);
    lines(&mut h, 30.0);
    rest(&mut h);
    assert!(fader_at(&h).y > at.y, "the fader is down out of the way again");

    // The pointer stays where the fader is going to be.
    hover(&mut h, at);
    let before = level(&h);
    lines(&mut h, -30.0);
    h.run_steps(15);
    assert!(h.get_by_role_and_label(Role::Slider, FADER).rect().contains(at), "the fader slid under the pointer");
    lines(&mut h, -3.0);
    lines(&mut h, 1.0);
    assert_eq!(level(&h), before, "the same scroll leaves it alone");
    rest(&mut h);
    lines(&mut h, 1.0);
    assert!(level(&h) > before, "a new turn, begun on it, does not");
}

#[test]
fn many_small_trackpad_movements_add_up_to_the_notches_they_make() {
    let mut h = wheel_mix(TALL, 1);
    let points = h.ctx.options(|o| o.input_options.line_scroll_speed);
    let controls = controls(&h);
    for (at, value, way) in controls {
        for modifiers in [Modifiers::NONE, Modifiers::CTRL] {
            hover(&mut h, at);
            let start = value(&h);
            turn(&mut h, MouseWheelUnit::Line, vec2(0.0, 3.0 * way), modifiers);
            let by_lines = value(&h) - start;
            assert!(by_lines * way > 0.0);
            rest(&mut h);
            let start = value(&h);
            for _ in 0..60 {
                turn(&mut h, MouseWheelUnit::Point, vec2(0.0, way * points / 20.0), modifiers);
            }
            let by_points = value(&h) - start;
            assert!((by_points - by_lines).abs() < 1e-3, "{by_points} by trackpad, {by_lines} by wheel ({modifiers:?})");
            rest(&mut h);
        }
    }
}

#[test]
fn a_sideways_swipe_over_a_fader_scrolls_the_strips() {
    let mut h = wheel_mix(TALL, 14);
    let at = fader_at(&h);
    let before = level(&h);
    hover(&mut h, at);
    for _ in 0..10 {
        turn(&mut h, MouseWheelUnit::Point, vec2(-6.0, -1.0), Modifiers::NONE);
    }
    rest(&mut h);
    assert!(fader_at(&h).x < at.x);
    assert_eq!(level(&h), before);
}

#[test]
fn one_turn_of_the_wheel_is_one_undo_step() {
    let mut h = wheel_mix(TALL, 1);
    let controls = controls(&h);
    for (at, value, way) in controls {
        hover(&mut h, at);
        let mut seen = vec![value(&h)];
        for _ in 0..2 {
            for _ in 0..3 {
                lines(&mut h, way);
                h.run_steps(6);
            }
            rest(&mut h);
            seen.push(value(&h));
        }
        assert!((seen[1] - seen[0]) * way > 0.0 && (seen[2] - seen[1]) * way > 0.0, "{seen:?}");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(value(&h), seen[1], "undo takes back the second turn only");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(value(&h), seen[0], "and the first turn in one step");
    }
}

#[test]
fn scrolling_elsewhere_does_not_hold_an_undo_step_open() {
    let mut h = wheel_mix(TALL, 14);
    let elsewhere = h.get_by_label("Insert A for Channel 1").rect().center();
    hover(&mut h, elsewhere);
    turn(&mut h, MouseWheelUnit::Point, vec2(-4.0, -9.0), Modifiers::NONE);
    let track = h.state().engine.session().tracks[0].id.0;
    h.state_mut().engine.execute_merged("mix.volume", &json!({"track": track, "db": -7.0}), "fader:test").unwrap();
    turn(&mut h, MouseWheelUnit::Point, vec2(-4.0, -9.0), Modifiers::NONE);
    h.step();
    assert_eq!(h.state().engine.merge_key(), None);
}

/// A ride with the wheel writes automation as a drag does, and lets go when the wheel rests.
#[test]
fn a_ride_by_wheel_is_written_in_touch() {
    let mut h = wheel_mix(TALL, 1);
    let at = fader_at(&h);
    let track = h.state().engine.session().tracks[0].id;
    h.state_mut().run("mix.automation_mode", json!({"tracks": [track.0], "mode": "touch"})).unwrap();
    let points = |h: &App| h.state().engine.session().tracks[0].lane(&AutoParam::Volume).map_or(0, |l| l.points.len());
    hover(&mut h, at);
    h.state_mut().run("transport.play", json!({})).unwrap();
    h.run_steps(5);
    let (from, none) = (level(&h), points(&h));
    for _ in 0..30 {
        turn(&mut h, MouseWheelUnit::Line, vec2(0.0, -0.2), Modifiers::NONE);
    }
    assert!(h.state().is_playing());
    assert!(level(&h) < from, "the wheel moves the fader");
    let written = points(&h);
    assert!(written > none + 2, "the ride is in the volume lane: {written} points");
    // Past the rest and the glide back to the old curve, nothing more is written.
    h.run_steps(90);
    let let_go = points(&h);
    h.run_steps(30);
    assert_eq!(points(&h), let_go, "Touch lets go once the wheel rests");
}

thread_local! {
    /// The Mix window's next events and its clock, and where its last pass drew Kick's fader.
    static MIX_EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    static MIX_TIME: Cell<f64> = const { Cell::new(0.0) };
    static KICK: Cell<Option<Pos2>> = const { Cell::new(None) };
}

fn windows() -> egui::ViewportIdMap<ViewportInfo> {
    let mix = ViewportInfo { parent: Some(ViewportId::ROOT), ..Default::default() };
    [(ViewportId::ROOT, ViewportInfo::default()), (ViewportId::from_hash_of("soundcraft.mix"), mix)].into_iter().collect()
}

/// Draws the Mix window as a native one, with a clock of its own as winit gives it.
fn render_mix(ctx: &egui::Context, viewport: egui::ImmediateViewport<'_>) {
    let input = RawInput {
        viewport_id: viewport.ids.this,
        viewports: windows(),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1400.0))),
        time: Some(MIX_TIME.get()),
        events: MIX_EVENTS.take(),
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, viewport.viewport_ui_cb);
    output.textures_delta.clear();
    let nodes = output.platform_output.accesskit_update.map(|u| u.nodes).unwrap_or_default();
    if let Some(b) = nodes.iter().find(|(_, n)| n.label() == Some("Kick level")).and_then(|(_, n)| n.bounds()) {
        KICK.set(Some(pos2(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32)));
    }
}

#[test]
fn one_turn_is_one_undo_step_in_a_separate_mix_window() {
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    ctx.enable_accesskit();
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(render_mix);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, soundcraft_ui_egui::Services::default());
    app.run("ui.wheel_controls", json!({"enabled": true})).unwrap();
    app.run("window.mix_separate", json!({"value": true})).unwrap();
    let mut time = 100.0;
    let mut frames = |app: &mut SoundApp, events: Vec<Event>, count: usize| {
        MIX_EVENTS.set(events);
        for _ in 0..count {
            time += 1.0 / 60.0;
            MIX_TIME.set(time - 90.0);
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0)));
            ctx.run_ui(RawInput { viewports: windows(), screen_rect, time: Some(time), ..Default::default() }, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            })
            .textures_delta
            .clear();
        }
    };
    frames(&mut app, Vec::new(), 6);
    let at = KICK.get().expect("Kick's fader in the Mix window");
    frames(&mut app, vec![Event::PointerMoved(at)], 3);
    let level = |app: &SoundApp| app.engine.session().track_by_name("Kick").unwrap().mixer.volume_db;
    let mut seen = vec![level(&app)];
    for _ in 0..2 {
        for _ in 0..3 {
            frames(&mut app, vec![event(MouseWheelUnit::Line, vec2(0.0, -1.0), Modifiers::NONE)], 6);
        }
        frames(&mut app, Vec::new(), 40);
        seen.push(level(&app));
    }
    assert!(seen[0] > seen[1] && seen[1] > seen[2], "{seen:?}");
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(level(&app), seen[1]);
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(level(&app), seen[0]);
}
