//! Editing the clip gain line with the mouse in the Clip Gain track view.
use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use serde_json::json;
use soundcraft_model::ClipId;
use soundcraft_time::Range;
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

/// The Kick track in the Clip Gain view, laid out: the app, its context, Kick's first clip, the lane, and
/// the clip's visible left and right edges on screen.
struct Kick {
    app: SoundApp,
    ctx: egui::Context,
    clip: soundcraft_model::Clip,
    lane: Rect,
    tl: Rect,
    x0: f32,
    x1: f32,
}

fn kick() -> Kick {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("track.height", json!({"tracks": ["Kick"], "height": "large"})).unwrap();
    app.run("track.view", json!({"tracks": ["Kick"], "view": "clip_gain"})).unwrap();
    app.run("view.clip_gain_line", json!({"value": true})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    frame(&ctx, &mut app, Modifiers::NONE, vec![]);
    frame(&ctx, &mut app, Modifiers::NONE, vec![]);
    let s = app.engine.session().clone();
    let track = s.track_by_name("Kick").unwrap();
    let clip = track.clips()[0].clone();
    let [x0, y0, x1, y1] = app.edit_layout.timeline;
    let tl = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
    let row = app.edit_layout.rows.iter().find(|(id, _)| *id == track.id.0).unwrap().1;
    let lane = Rect::from_min_max(pos2(tl.min.x, row[1]), pos2(tl.max.x, row[1] + track.height.points()));
    let (cx0, cx1) = (edit_window::x_of(&s, tl, clip.start).max(tl.min.x), edit_window::x_of(&s, tl, clip.end()).min(tl.max.x));
    assert!(cx1 - cx0 > 80.0, "the clip is wide enough on screen to work on");
    Kick { app, ctx, clip, lane, tl, x0: cx0, x1: cx1 }
}

impl Kick {
    /// Press at `from`, move through `path` (offsets from `from`) and release at its last offset, all with
    /// `modifiers` held.
    fn drag(&mut self, from: Pos2, path: &[egui::Vec2], modifiers: Modifiers) {
        let (ctx, app) = (&self.ctx, &mut self.app);
        frame(ctx, app, modifiers, vec![Event::PointerMoved(from)]);
        frame(ctx, app, modifiers, vec![button(from, true, modifiers)]);
        for d in path {
            frame(ctx, app, modifiers, vec![Event::PointerMoved(from + *d)]);
        }
        let end = from + *path.last().unwrap();
        frame(ctx, app, modifiers, vec![button(end, false, modifiers)]);
        frame(ctx, app, Modifiers::NONE, vec![]);
    }

    fn gain(&self) -> f32 {
        self.app.engine.session().find_clip(self.clip.id).unwrap().1.gain_db
    }

    /// The lowest breakpoint's level.
    fn lowest(&self) -> f32 {
        let c = self.app.engine.session().find_clip(self.clip.id).unwrap().1;
        c.gain_db + c.gain_env.iter().map(|p| p.1).fold(f32::INFINITY, f32::min)
    }

    /// Add a breakpoint `k` of the way across the clip, at `db`; returns its session position.
    fn point(&mut self, k: f64, db: f64) -> i64 {
        let at = self.clip.start + (self.clip.length as f64 * k) as i64;
        self.app.run("clip.gain_point", json!({"clip": self.clip.id.0, "at": at, "db": db})).unwrap();
        frame(&self.ctx, &mut self.app, Modifiers::NONE, vec![]);
        at
    }

    fn x_at(&self, at: i64) -> f32 {
        edit_window::x_of(self.app.engine.session(), self.tl, at)
    }
}

#[test]
fn a_breakpoint_below_the_shown_range_keeps_its_level_when_dragged_sideways() {
    let mut k = kick();
    let at = k.point(0.5, -100.0);
    let before = k.lowest();
    // The point is drawn at the bottom of the shown range, 3 points above the clip body's bottom edge.
    let drawn = pos2(k.x_at(at), k.lane.max.y - 4.0);
    k.drag(drawn, &[vec2(3.0, 0.0), vec2(6.0, 0.0), vec2(20.0, 0.0), vec2(40.0, 0.0)], Modifiers::NONE);
    assert!((k.lowest() - before).abs() < 1e-3, "{} vs {before}: a sideways drag changed the level", k.lowest());
}

#[test]
fn a_gain_line_drag_lands_where_the_pointer_is_released() {
    let mut k = kick();
    let on_line = pos2(k.x0 + (k.x1 - k.x0) * 0.3, k.lane.center().y);
    let start = k.gain();
    let (ctx, app) = (&k.ctx, &mut k.app);
    frame(ctx, app, Modifiers::NONE, vec![Event::PointerMoved(on_line)]);
    frame(ctx, app, Modifiers::NONE, vec![button(on_line, true, Modifiers::NONE)]);
    for dy in [3.0, 6.0, 10.0, 15.0, 20.0] {
        frame(ctx, app, Modifiers::NONE, vec![Event::PointerMoved(on_line - vec2(0.0, dy))]);
    }
    let mid = k.gain();
    assert!(mid > start);
    let end = on_line - vec2(0.0, 40.0);
    frame(&k.ctx, &mut k.app, Modifiers::NONE, vec![Event::PointerMoved(end), button(end, false, Modifiers::NONE)]);
    frame(&k.ctx, &mut k.app, Modifiers::NONE, vec![]);
    assert!(k.gain() > mid, "{} vs {mid}: the move in the release frame was dropped", k.gain());
    k.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(k.gain(), start, "the whole drag is one undo step");
}

#[test]
fn a_command_drag_with_the_selector_leaves_breakpoints_alone() {
    let mut k = kick();
    k.app.run("edit.tool", json!({"tool": "selector"})).unwrap();
    let at = k.point(0.6, 0.0);
    let p = pos2(k.x_at(at), k.lane.center().y);
    let rel = at - k.clip.start;
    let before = level(&k.app, k.clip.id, rel);
    k.drag(p, &[vec2(0.0, -3.0), vec2(0.0, -6.0), vec2(0.0, -30.0)], Modifiers::COMMAND);
    assert!((level(&k.app, k.clip.id, rel) - before).abs() < 1e-3, "the Selector's Command-drag moved a breakpoint");
}

#[test]
fn a_command_click_on_a_smart_tool_trim_edge_adds_no_breakpoint() {
    let mut k = kick();
    k.app.run("edit.tool", json!({"tool": "smart"})).unwrap();
    let start = k.x_at(k.clip.start);
    assert!(start > k.tl.min.x + 6.0, "the clip's start edge is on screen");
    // Below the fade corner, so only the trim edge is under the pointer.
    let y = k.lane.center().y + k.lane.height() * 0.25;
    click(&k.ctx, &mut k.app, pos2(start + 2.0, y), Modifiers::COMMAND);
    assert_eq!(breakpoints(&k.app, k.clip.id), 0, "the trim edge kept the click");
    click(&k.ctx, &mut k.app, pos2(start + 30.0, y), Modifiers::COMMAND);
    assert!(breakpoints(&k.app, k.clip.id) > 0, "inside the clip, away from the edge, Ctrl/Cmd-click adds a breakpoint");
}

#[test]
fn dragging_a_breakpoint_straight_up_in_grid_mode_keeps_its_time() {
    let mut k = kick();
    k.app.run("edit.mode", json!({"mode": "grid"})).unwrap();
    // A point off the grid, at 0 dB, so it is drawn on the lane's centre line.
    let at = k.clip.start + (k.clip.length as f64 * 0.37) as i64 + 7;
    k.app.run("clip.gain_point", json!({"clip": k.clip.id.0, "at": at, "db": 0.0})).unwrap();
    frame(&k.ctx, &mut k.app, Modifiers::NONE, vec![]);
    let rel = at - k.clip.start;
    let before = level(&k.app, k.clip.id, rel);
    k.drag(pos2(k.x_at(at), k.lane.center().y), &[vec2(0.0, -3.0), vec2(0.0, -6.0), vec2(0.0, -20.0)], Modifiers::NONE);
    let env = k.app.engine.session().find_clip(k.clip.id).unwrap().1.gain_env.clone();
    assert!(env.iter().any(|p| p.0 == rel), "a straight-up drag moved the point in time: {env:?}");
    assert!(level(&k.app, k.clip.id, rel) > before, "the drag raised the point");
}

#[test]
fn a_bypassed_gain_is_checked_in_the_menu_and_stays_bypassed_while_it_changes() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let clip = app.engine.session().track_by_name("Kick").unwrap().clips()[0].id;
    app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
    app.run("clip.gain", json!({"clips": [clip.0], "db": -6.0})).unwrap();
    let checked = |app: &SoundApp| soundcraft_ui_egui::menus::item_state(app, "Clip > Clip Gain > Bypass", Some("clip.gain_bypass")).1;
    assert!(!checked(&app));
    app.run("clip.gain_bypass", json!({})).unwrap();
    assert!(checked(&app));
    app.run("clip.gain", json!({"clips": [clip.0], "db": -3.0})).unwrap();
    assert!(checked(&app), "changing a bypassed gain leaves it bypassed");
    assert_eq!(level(&app, clip, 0), -3.0);
}

/// How many shapes the window paints, and how many of them are lines that show within the lane.
fn shapes(k: &mut Kick) -> (usize, usize) {
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), ..Default::default() };
    let mut out = k.ctx.run_ui(raw, |ui| {
        k.app.logic(ui.ctx());
        k.app.ui(ui);
    });
    out.textures_delta.clear();
    let shown = out.shapes.iter().filter(|c| matches!(c.shape, egui::Shape::LineSegment { .. }) && k.lane.intersects(c.shape.visual_bounding_rect()));
    (out.shapes.len(), shown.count())
}

#[test]
fn a_bypassed_gain_line_of_a_long_clip_draws_only_what_is_on_screen() {
    let mut k = kick();
    let id = k.clip.id;
    // An hour long and seen from the middle, once so close that a whole line of dashes would never end.
    k.app.engine.session_mut().find_clip_mut(id).unwrap().length = 48_000 * 3_600;
    k.app.run("clip.gain", json!({"clips": [id.0], "db": -6.0})).unwrap();
    for zoom in [10.0, 1.0] {
        k.app.run("view.zoom_set", json!({"samples_per_px": zoom})).unwrap();
        k.app.engine.session_mut().edit.zoom.scroll = k.clip.start + 48_000 * 1_800;
        k.app.run("clip.gain_bypass", json!({"clips": [id.0], "value": false})).unwrap();
        let on = shapes(&mut k);
        k.app.run("clip.gain_bypass", json!({"clips": [id.0], "value": true})).unwrap();
        let off = shapes(&mut k);
        assert!(off.0 < on.0 + 2_000, "{} shapes with the gain on, {} with it bypassed", on.0, off.0);
        assert!(off.1 > on.1 + 20, "the dashes show in the lane: {} lines with the gain on, {} with it bypassed", on.1, off.1);
    }
}

#[test]
fn a_time_selection_over_the_start_of_a_long_bypassed_clip_makes_no_dashes_off_screen() {
    let mut k = kick();
    let id = k.clip.id;
    let track = k.app.engine.session().track_by_name("Kick").unwrap().id;
    k.app.engine.session_mut().find_clip_mut(id).unwrap().length = 48_000 * 3_600;
    k.app.run("clip.gain", json!({"clips": [id.0], "db": -6.0})).unwrap();
    // The selection covers the clip's first two minutes, and the view is in the middle: the parts left of the screen
    // are off screen to the left, so their clipped ranges are inverted.
    let edit = &mut k.app.engine.session_mut().edit;
    edit.selected_tracks = vec![track];
    edit.selection = Range::new(k.clip.start, k.clip.start + 48_000 * 120);
    for zoom in [10.0, 1.0] {
        k.app.run("view.zoom_set", json!({"samples_per_px": zoom})).unwrap();
        k.app.engine.session_mut().edit.zoom.scroll = k.clip.start + 48_000 * 1_800;
        k.app.run("clip.gain_bypass", json!({"clips": [id.0], "value": false})).unwrap();
        let on = shapes(&mut k);
        k.app.run("clip.gain_bypass", json!({"clips": [id.0], "value": true})).unwrap();
        let off = shapes(&mut k);
        assert!(off.0 < on.0 + 2_000, "{} shapes with the gain on, {} with it bypassed", on.0, off.0);
        assert!(off.1 > on.1 + 20, "the dashes show in the lane: {} lines with the gain on, {} with it bypassed", on.1, off.1);
    }
}
