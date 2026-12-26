//! The controller lanes under the velocities: the modulation wheel, the pitch bend, a pedal or any other controller, drawn
//! over time with the pencil, a line or a curve. Each drawing is one `midi.ctrl_set`.

use super::{KEY_W, Roll, say_error};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, regular};
use egui::{Align2, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::cmd::MidiEditorTool;
use soundcraft_midi::{CtrlEvent, CtrlKind, Sequence};
use soundcraft_model::ClipId;
use std::collections::BTreeMap;

/// A lane's height, with the gap above it.
const LANE_H: f32 = 58.0;
const GAP: f32 = 3.0;
/// The least the notes keep when lanes are shown.
const NOTES_LEAST: f32 = 110.0;
/// Ticks between two points of a drawing: a sixty-fourth of a quarter note's worth and more hears as continuous.
const STEP: i64 = 20;
/// The most points one line makes, however long.
const MOST: i64 = 4000;

/// What a lane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Cc(u8),
    Bend,
    Pressure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LaneShape {
    #[default]
    Free,
    Line,
    Curve,
}

impl LaneShape {
    pub(super) const ALL: [(Self, &'static str); 3] = [(Self::Free, "Pencil"), (Self::Line, "Line"), (Self::Curve, "Curve")];
}

#[derive(Debug, Clone)]
struct LaneDrag {
    lane: Lane,
    from: (i64, i32),
    to: (i64, i32),
    /// The freehand points so far.
    path: BTreeMap<i64, i32>,
    erase: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Lanes {
    pub(super) shown: Vec<Lane>,
    pub(super) shape: LaneShape,
    drag: Option<LaneDrag>,
    /// The clip whose own controllers were last brought up.
    looked_at: Option<ClipId>,
    /// The number in the menu's field for any other controller.
    other: u8,
}

/// The controllers the menu offers by name.
const NAMED: [(Lane, &str); 10] = [
    (Lane::Cc(1), "Modulation Wheel"),
    (Lane::Bend, "Pitch Bend"),
    (Lane::Cc(64), "Sustain Pedal"),
    (Lane::Cc(11), "Expression"),
    (Lane::Cc(7), "Channel Volume"),
    (Lane::Cc(10), "Channel Pan"),
    (Lane::Cc(2), "Breath"),
    (Lane::Cc(74), "Filter Cutoff"),
    (Lane::Cc(71), "Resonance"),
    (Lane::Pressure, "Channel Pressure"),
];

impl Lane {
    fn of(kind: CtrlKind) -> Option<Self> {
        match kind {
            CtrlKind::Cc(n) => Some(Self::Cc(n)),
            CtrlKind::PitchBend => Some(Self::Bend),
            CtrlKind::ChannelPressure => Some(Self::Pressure),
            _ => None,
        }
    }

    fn kind(self) -> CtrlKind {
        match self {
            Self::Cc(n) => CtrlKind::Cc(n),
            Self::Bend => CtrlKind::PitchBend,
            Self::Pressure => CtrlKind::ChannelPressure,
        }
    }

    fn param(self) -> serde_json::Value {
        match self {
            Self::Cc(n) => json!(n),
            Self::Bend => json!("pitch_bend"),
            Self::Pressure => json!("pressure"),
        }
    }

    pub(super) fn name(self) -> String {
        match (NAMED.iter().find(|(l, _)| *l == self), self) {
            (Some((_, name)), Self::Cc(n)) => format!("{} (CC {n})", text(name)),
            (Some((_, name)), _) => text(name).to_string(),
            (None, Self::Cc(n)) => format!("CC {n}"),
            _ => String::new(),
        }
    }

    /// What fits beside the lane, under the piano keys.
    fn short(self) -> String {
        match self {
            Self::Cc(n) => format!("CC {n}"),
            Self::Bend => "Bend".into(),
            Self::Pressure => "Press.".into(),
        }
    }

    fn limits(self) -> (i32, i32) {
        if self == Self::Bend { (-8192, 8191) } else { (0, 127) }
    }

    /// Down or up, nothing between: the pedals.
    fn switch(self) -> bool {
        matches!(self, Self::Cc(64..=69))
    }

    fn y_of(self, value: i32, r: Rect) -> f32 {
        let (low, high) = self.limits();
        r.max.y - 2.0 - (value - low) as f32 / (high - low) as f32 * (r.height() - 4.0)
    }

    fn value_at(self, y: f32, r: Rect) -> i32 {
        let (low, high) = self.limits();
        let part = ((r.max.y - 2.0 - y) / (r.height() - 4.0)).clamp(0.0, 1.0);
        if self.switch() {
            return if part >= 0.5 { high } else { low };
        }
        let value = low + (part * (high - low) as f32).round() as i32;
        // The bend's rest is easy to hit.
        if self == Self::Bend && value.abs() < 300 { 0 } else { value }
    }

    /// The channel its events are on: that of the ones there, else the notes'.
    fn channel(self, seq: &Sequence) -> u8 {
        seq.ctrls.iter().find(|c| c.kind == self.kind()).map(|c| c.channel).or_else(|| seq.notes.first().map(|n| n.channel)).unwrap_or(0)
    }
}

impl Lanes {
    /// In the editor's own window a clip opens with the controllers it holds.
    pub(super) fn open_with(&mut self, cid: ClipId, seq: &Sequence) {
        if self.looked_at.replace(cid) == Some(cid) {
            return;
        }
        self.drag = None;
        for lane in seq.ctrls.iter().filter_map(|c| Lane::of(c.kind)) {
            if self.shown.len() >= 3 {
                break;
            }
            if !matches!(lane, Lane::Cc(0 | 32 | 120..=127)) && !self.shown.contains(&lane) {
                self.shown.push(lane);
            }
        }
    }

    pub(super) fn add(&mut self, lane: Lane) {
        if !self.shown.contains(&lane) {
            self.shown.push(lane);
        }
    }

    /// The height the lanes take under a roll that would be `notes` high without them.
    pub(super) fn height(&self, notes: f32) -> f32 {
        let room = ((notes - NOTES_LEAST) / (LANE_H + GAP)).floor().max(0.0) as usize;
        self.shown.len().min(room) as f32 * (LANE_H + GAP)
    }
}

/// The value of `lane` in force at `tick`, before any drawing in progress.
fn value_before(events: &[CtrlEvent], tick: i64) -> Option<i32> {
    events.iter().rev().find(|c| c.tick <= tick).map(|c| c.value)
}

/// The points a drag makes, and the range it takes the place of.
fn drawing(d: &LaneDrag, shape: LaneShape, len: i64) -> (i64, i64, Vec<(i64, i32)>) {
    let last = len.saturating_sub(1).max(0);
    let cut = |t: i64| t.clamp(0, last);
    if shape == LaneShape::Free || d.erase {
        let start = d.path.keys().next().copied().map_or(0, cut);
        let end = d.path.keys().next_back().copied().map_or(0, cut);
        let points = if d.erase { Vec::new() } else { d.path.iter().map(|(t, v)| (cut(*t), *v)).collect() };
        return (start, end.saturating_add(1), points);
    }
    let ((a, va), (b, vb)) = if d.from.0 <= d.to.0 { (d.from, d.to) } else { (d.to, d.from) };
    let (a, b) = (cut(a), cut(b));
    let span = (b - a).max(1);
    let step = STEP.max(span / MOST);
    let at = |t: i64| {
        let x = (t - a) as f64 / span as f64;
        let x = if shape == LaneShape::Curve { x * x * (3.0 - 2.0 * x) } else { x };
        (f64::from(va) + f64::from(vb - va) * x).round() as i32
    };
    let mut points: Vec<(i64, i32)> = (0..=span / step).map(|i| a + i * step).filter(|t| *t < b).map(|t| (t, at(t))).collect();
    points.push((b, vb));
    (a, b.saturating_add(1), points)
}

/// Joins the freehand path from its last point to `to`, so a quick stroke has no holes.
fn stroke_to(path: &mut BTreeMap<i64, i32>, from: (i64, i32), to: (i64, i32)) {
    let ((a, va), (b, vb)) = if from.0 <= to.0 { (from, to) } else { (to, from) };
    let _ = path.extract_if(a..=b, |_, _| true).count();
    let span = b - a;
    let step = STEP.max(span / MOST);
    for i in 0..=span / step {
        let t = a + i * step;
        path.insert(t, va + ((vb - va) as f64 * (t - a) as f64 / span.max(1) as f64).round() as i32);
    }
    path.insert(to.0, to.1);
}

/// The lanes in `area`, as wide as the roll; `left` is where the column of their names begins.
pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, cid: ClipId, area: Rect, left: f32, base: Color32) {
    let fitting = (area.height() / (LANE_H + GAP)).round() as usize;
    let shown: Vec<Lane> = app.midi.lanes.shown.iter().copied().take(fitting).collect();
    for (i, lane) in shown.into_iter().enumerate() {
        let top = area.min.y + i as f32 * (LANE_H + GAP) + GAP;
        let r = Rect::from_min_max(pos2(area.min.x, top), pos2(area.max.x, top + LANE_H));
        one(app, ui, g, cid, (lane, r), left, base);
    }
}

fn one(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, cid: ClipId, (lane, r): (Lane, Rect), left: f32, base: Color32) {
    let t = Tokens::current();
    let channel = lane.channel(g.sequence);
    let mut events: Vec<CtrlEvent> =
        g.sequence.ctrls.iter().filter(|c| c.kind == lane.kind() && c.channel == channel && c.tick < g.len_ticks).copied().collect();
    events.sort_by_key(|c| c.tick);
    let resp = ui.interact(r, ui.scope_id().with(("midi-lane", cid.0, lane.short())), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, lane.name()));
    let point = |p: egui::Pos2| ((g.tick_at(p.x) as i64).clamp(0, g.len_ticks - 1), lane.value_at(p.y, r));
    pointer(app, ui, g, cid, lane, channel, &resp, &point);
    let mine = app.midi.lanes.drag.as_ref().filter(|d| d.lane == lane);
    if let Some(d) = mine {
        // What the release will leave.
        let (a, b, points) = drawing(d, app.midi.lanes.shape, g.len_ticks);
        events.retain(|c| !(a..b).contains(&c.tick));
        events.extend(points.into_iter().map(|(tick, value)| CtrlEvent { tick, channel, kind: lane.kind(), value }));
        events.sort_by_key(|c| c.tick);
    }
    let painter = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    painter.rect_filled(r, 0.0, Color32::from_rgb(28, 28, 30));
    let rest = lane.y_of(0, r);
    painter.line_segment([pos2(r.min.x, rest), pos2(r.max.x, rest)], Stroke::new(1.0, Color32::from_gray(64)));
    // From the last event out of view on the left to the first one out of view on the right.
    let first = events.partition_point(|c| g.x_of(c.tick) < r.min.x).saturating_sub(1);
    for (i, c) in events.iter().enumerate().skip(first) {
        // Whole points, so that dense events leave no seams.
        let x = g.x_of(c.tick).round();
        if x > r.max.x {
            break;
        }
        let to = events.get(i + 1).map_or(g.len_ticks, |n| n.tick);
        let (x2, y) = (g.x_of(to).round(), lane.y_of(c.value, r));
        painter.rect_filled(Rect::from_two_pos(pos2(x, y), pos2(x2, rest)), 0.0, base.gamma_multiply(0.35));
        painter.line_segment([pos2(x, y), pos2(x2, y)], Stroke::new(1.5, base));
        if let Some(n) = events.get(i + 1) {
            painter.line_segment([pos2(x2, y), pos2(x2, lane.y_of(n.value, r))], Stroke::new(1.0, base.gamma_multiply(0.7)));
        }
        if x2 - x > 7.0 {
            painter.circle_filled(pos2(x, y), 2.5, base);
        }
    }
    painter.text(r.left_top() + vec2(5.0, 3.0), Align2::LEFT_TOP, lane.name(), regular(9.5), t.text_dim);
    if events.is_empty() {
        painter.text(r.center(), Align2::CENTER_CENTER, text("Drag here to draw"), regular(10.5), t.text_dim);
    }
    // Beside it: its menu, and the value under the pointer.
    let hover = resp.hover_pos().map(|p| if mine_drags(app, lane) { point(p).1 } else { value_before(&events, point(p).0).unwrap_or(0) });
    if let Some(v) = hover {
        ui.painter().text(pos2(left + 6.0, r.max.y - 9.0), Align2::LEFT_CENTER, v.to_string(), regular(10.0), t.text);
    }
    lane_menu(app, ui, cid, lane, channel, Rect::from_min_size(pos2(left + 2.0, r.min.y + 2.0), vec2(KEY_W - 5.0, 18.0)), g.len_ticks);
}

fn mine_drags(app: &SoundApp, lane: Lane) -> bool {
    app.midi.lanes.drag.as_ref().is_some_and(|d| d.lane == lane)
}

#[allow(clippy::too_many_arguments, reason = "one lane's place, and what it draws on")]
fn pointer(
    app: &mut SoundApp,
    ui: &Ui,
    g: &Roll<'_>,
    cid: ClipId,
    lane: Lane,
    channel: u8,
    resp: &egui::Response,
    point: &dyn Fn(egui::Pos2) -> (i64, i32),
) {
    let shape = app.midi.lanes.shape;
    // The ends of a line fall on the grid.
    let on_grid = |(tick, v): (i64, i32)| if shape == LaneShape::Free { (tick, v) } else { (g.snap(tick as f32).clamp(0, g.len_ticks - 1), v) };
    let erase = MidiEditorTool::current(app.engine.session()) == MidiEditorTool::Erase;
    if resp.hovered() {
        ui.set_cursor_icon(egui::CursorIcon::Crosshair);
    }
    if resp.drag_started_by(egui::PointerButton::Primary)
        && let Some(p) = ui.input(|i| i.pointer.press_origin()).or_else(|| resp.interact_pointer_pos())
    {
        let from = on_grid(point(p));
        app.midi.lanes.drag = Some(LaneDrag { lane, from, to: from, path: BTreeMap::from([from]), erase });
    }
    if mine_drags(app, lane) && (crate::framework::escape_pressed(ui.ctx()) || !(resp.dragged() || resp.drag_stopped())) {
        app.midi.lanes.drag = None;
    }
    if let Some(p) = resp.interact_pointer_pos()
        && let Some(d) = app.midi.lanes.drag.as_mut().filter(|d| d.lane == lane)
    {
        let to = on_grid(point(p));
        if to != d.to {
            stroke_to(&mut d.path, d.to, to);
            d.to = to;
        }
    }
    let send = |app: &mut SoundApp, start: i64, end: i64, points: &[(i64, i32)]| {
        let p = json!({"clip": cid.0, "controller": lane.param(), "channel": channel, "start_ticks": start, "end_ticks": end, "points": points});
        let done = app.run("midi.ctrl_set", p);
        say_error(app, done);
    };
    if resp.drag_stopped()
        && let Some(d) = app.midi.lanes.drag.take_if(|d| d.lane == lane)
    {
        let (start, end, points) = drawing(&d, shape, g.len_ticks);
        send(app, start, end, &points);
    } else if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        // One value from the grid line at or before the pointer on, until the next one.
        let (tick, value) = point(p);
        let grid = g.grid_ticks.max(1);
        let start = tick - tick % grid;
        if erase {
            send(app, start, start + grid, &[]);
        } else {
            send(app, start, start + 1, &[(start, value)]);
        }
    }
}

fn lane_menu(app: &mut SoundApp, ui: &mut Ui, cid: ClipId, lane: Lane, channel: u8, at: Rect, len: i64) {
    let mut side = ui.new_child(egui::UiBuilder::new().max_rect(at).id_salt(("midi-lane-menu", lane.short())));
    side.spacing_mut().button_padding = vec2(3.0, 1.0);
    side.style_mut().override_font_id = Some(regular(10.0));
    let button = side.menu_button(lane.short(), |ui| {
        ui.style_mut().override_font_id = None;
        ui.label(lane.name());
        ui.separator();
        shapes(app, ui);
        ui.separator();
        if ui.button(text("Clear This Controller")).clicked() {
            let p = json!({"clip": cid.0, "controller": lane.param(), "channel": channel, "start_ticks": 0, "end_ticks": len});
            let done = app.run("midi.ctrl_set", p);
            say_error(app, done);
            ui.close();
        }
        if ui.button(text("Hide This Lane")).clicked() {
            app.midi.lanes.shown.retain(|l| *l != lane);
            ui.close();
        }
    });
    button.response.on_hover_text(lane.name());
}

/// How a drag draws.
pub(super) fn shapes(app: &mut SoundApp, ui: &mut Ui) {
    for (shape, name) in LaneShape::ALL {
        if crate::widgets::radio(ui, app.midi.lanes.shape == shape, text(name)).clicked() {
            app.midi.lanes.shape = shape;
        }
    }
}

/// The menu that adds a lane.
pub(super) fn add_menu(app: &mut SoundApp, ui: &mut Ui, label: &str) {
    let resp = ui.menu_button(label, |ui| {
        for (lane, _) in NAMED {
            let mut on = app.midi.lanes.shown.contains(&lane);
            if ui.checkbox(&mut on, lane.name()).changed() {
                if on {
                    app.midi.lanes.add(lane);
                } else {
                    app.midi.lanes.shown.retain(|l| *l != lane);
                }
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            let name = ui.label(text("Other controller:")).id;
            ui.add(egui::DragValue::new(&mut app.midi.lanes.other).range(0..=119)).labelled_by(name);
            if ui.button(text("Add")).clicked() {
                let lane = Lane::Cc(app.midi.lanes.other);
                app.midi.lanes.add(lane);
                ui.close();
            }
        });
    });
    resp.response.on_hover_text(text("Show or hide controller lanes under the notes"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drag(from: (i64, i32), to: (i64, i32)) -> LaneDrag {
        LaneDrag { lane: Lane::Cc(1), from, to, path: BTreeMap::new(), erase: false }
    }

    #[test]
    fn a_line_goes_from_one_end_to_the_other_whichever_way_it_is_drawn() {
        for (from, to) in [((0, 0), (1000, 100)), ((1000, 100), (0, 0))] {
            let (a, b, points) = drawing(&drag(from, to), LaneShape::Line, 4000);
            assert_eq!((a, b), (0, 1001));
            assert_eq!((points.first(), points.last()), (Some(&(0, 0)), Some(&(1000, 100))));
            assert!(points.iter().all(|(t, v)| (i64::from(*v) - t / 10).abs() <= 1), "{points:?}");
        }
        let (_, _, curve) = drawing(&drag((0, 0), (1000, 100)), LaneShape::Curve, 4000);
        assert!(curve.is_sorted() && curve.iter().any(|(t, v)| *t == 200 && *v < 15), "slow at its ends: {curve:?}");
    }

    #[test]
    fn a_line_stays_in_the_clip_and_has_a_bounded_number_of_points() {
        let (a, b, points) = drawing(&drag((-50, 3), (i64::MAX / 4, 9)), LaneShape::Line, 960 * 4 * 1000);
        assert_eq!((a, b), (0, 960 * 4 * 1000));
        assert!(points.len() < 5000 && points.iter().all(|(t, _)| (a..b).contains(t)));
    }

    #[test]
    fn a_stroke_that_comes_back_draws_over_itself() {
        let mut path = BTreeMap::from([(0, 0)]);
        stroke_to(&mut path, (0, 0), (100, 100));
        assert!(path.len() > 4);
        stroke_to(&mut path, (100, 100), (40, 10));
        assert_eq!(path.get(&40), Some(&10));
        assert!(path.range(41..100).all(|(_, v)| *v > 9));
    }

    #[test]
    fn a_pedal_is_up_or_down_and_the_bend_rests_in_the_middle() {
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, LANE_H));
        assert_eq!((Lane::Cc(64).value_at(5.0, r), Lane::Cc(64).value_at(50.0, r)), (127, 0));
        assert_eq!(Lane::Bend.value_at(LANE_H / 2.0, r), 0);
        assert_eq!((Lane::Bend.value_at(0.0, r), Lane::Bend.value_at(LANE_H, r)), (8191, -8192));
        for v in [0, 1, 64, 127] {
            assert_eq!(Lane::Cc(1).value_at(Lane::Cc(1).y_of(v, r), r), v);
        }
    }
}
