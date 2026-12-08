//! Editing the clip gain line with the mouse in the Clip Gain track view.
use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use serde_json::json;
use soundcraft_model::ClipId;
use soundcraft_ui_egui::{Services, SoundApp, edit_window};

fn frame(ctx: &egui::Context, app: &mut SoundApp, modifiers: Modifiers, mut events: Vec<Event>) {
    events.insert(0, Event::ModifiersChanged(modifiers));
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
    ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    })
    .textures_delta
    .clear();
}

fn button(pos: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
}

/// A click at `at` with `modifiers` held.
fn click(ctx: &egui::Context, app: &mut SoundApp, at: Pos2, modifiers: Modifiers) {
    frame(ctx, app, modifiers, vec![Event::PointerMoved(at)]);
    frame(ctx, app, modifiers, vec![button(at, true, modifiers)]);
    frame(ctx, app, modifiers, vec![button(at, false, modifiers)]);
    frame(ctx, app, Modifiers::NONE, vec![]);
}

/// A drag from `from` straight up by `dy` points, then release.
fn drag_up(ctx: &egui::Context, app: &mut SoundApp, from: Pos2, dy: f32) {
    let none = Modifiers::NONE;
    frame(ctx, app, none, vec![Event::PointerMoved(from)]);
    frame(ctx, app, none, vec![button(from, true, none)]);
    for k in [3.0, 6.0, dy / 2.0, dy] {
        frame(ctx, app, none, vec![Event::PointerMoved(from - vec2(0.0, k))]);
    }
    frame(ctx, app, none, vec![button(from - vec2(0.0, dy), false, none)]);
    frame(ctx, app, none, vec![]);
}

/// The gain line's level `rel` samples into the clip.
fn level(app: &SoundApp, clip: ClipId, rel: i64) -> f32 {
    let c = app.engine.session().find_clip(clip).unwrap().1;
    c.gain_db + c.env_db_at(rel)
}

fn breakpoints(app: &SoundApp, clip: ClipId) -> usize {
    app.engine.session().find_clip(clip).unwrap().1.gain_env.len()
}

#[test]
fn the_gain_line_takes_clicks_drags_and_alt_clicks_in_the_clip_gain_view() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("track.height", json!({"tracks": ["Kick"], "height": "large"})).unwrap();
    app.run("track.view", json!({"tracks": ["Kick"], "view": "clip_gain"})).unwrap();
    app.run("view.clip_gain_line", json!({"value": true})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    frame(&ctx, &mut app, Modifiers::NONE, vec![]);
    frame(&ctx, &mut app, Modifiers::NONE, vec![]);
    let s = app.engine.session().clone();
    let kick = s.track_by_name("Kick").unwrap();
    let clip = kick.clips()[0].clone();
    let [x0, y0, x1, y1] = app.edit_layout.timeline;
    let tl = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
    let row = app.edit_layout.rows.iter().find(|(id, _)| *id == kick.id.0).unwrap().1;
    let lane = Rect::from_min_max(pos2(tl.min.x, row[1]), pos2(tl.max.x, row[1] + kick.height.points()));
    let (cx0, cx1) = (edit_window::x_of(&s, tl, clip.start).max(tl.min.x), edit_window::x_of(&s, tl, clip.end()).min(tl.max.x));
    assert!(cx1 - cx0 > 80.0, "the clip is wide enough on screen to work on");
    let rel = |x: f32| edit_window::sample_at(&s, tl, x) - clip.start;

    // Dragging the flat line (at its 0 dB height, mid-lane) raises the whole clip's gain, in one undo step.
    let on_line = pos2(cx0 + (cx1 - cx0) * 0.3, lane.center().y);
    drag_up(&ctx, &mut app, on_line, 20.0);
    assert!(app.engine.session().find_clip(clip.id).unwrap().1.gain_db > 0.0, "dragging the line up raised the clip gain");
    assert_eq!(breakpoints(&app, clip.id), 0, "dragging the line adds no breakpoint");
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(app.engine.session().find_clip(clip.id).unwrap().1.gain_db, clip.gain_db);

    // Ctrl/Cmd-click below the line adds a breakpoint there: the line dips at that time, and the clip start keeps its level.
    let at = pos2(cx0 + (cx1 - cx0) * 0.6, lane.center().y + lane.height() * 0.25);
    let start_level = level(&app, clip.id, 0);
    click(&ctx, &mut app, at, Modifiers::COMMAND);
    assert!(breakpoints(&app, clip.id) > 0, "Ctrl/Cmd-click added a breakpoint");
    let dipped = level(&app, clip.id, rel(at.x));
    assert!(dipped < start_level, "{dipped} vs {start_level}");
    assert!((level(&app, clip.id, 0) - start_level).abs() < 1e-3);

    // Dragging the breakpoint up raises the line there; the whole drag undoes as one step.
    let count = breakpoints(&app, clip.id);
    drag_up(&ctx, &mut app, at, 30.0);
    let raised = level(&app, clip.id, rel(at.x));
    assert!(raised > dipped, "{raised} vs {dipped}");
    assert_eq!(breakpoints(&app, clip.id), count, "the breakpoint moved rather than another being added");
    app.run("edit.undo", json!({})).unwrap();
    assert!((level(&app, clip.id, rel(at.x)) - dipped).abs() < 1e-3);
    app.run("edit.redo", json!({})).unwrap();

    // Alt-click on the breakpoint deletes it.
    click(&ctx, &mut app, at - vec2(0.0, 30.0), Modifiers::ALT);
    assert!(breakpoints(&app, clip.id) < count, "Alt-click removed the breakpoint");
}
