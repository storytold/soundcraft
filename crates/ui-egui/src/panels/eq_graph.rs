//! What each band of an equalizer does, painted over its response plot: a filled shape per band under the curve of them
//! all, and a disc in the band's colour, with its short name, on each of the plot's nodes. The shared plot has the grid,
//! the nodes' dragging and their keyboard; this paints where the plot's nodes stand, and lets the part of a disc that is
//! wider than its node (its `Rim`) take the pointer for the node.

use std::sync::Arc;

use craft_audio::ui::response::NodeOutput;
use craft_behavior::{CancelReason, EditEvent, EditEvents, GestureId, Mixed};
use craft_ui::contract::EditResponse;
use egui::{
    Align2, Color32, CursorIcon, Event, Id, Mesh, MouseWheelUnit, Painter, PointerButton, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind,
    Vec2, pos2, vec2,
};

use super::{Tokens, Ui, bold, regular};
use crate::skin::Skin;
use crate::theme::is_light;

/// How strongly a band's colour covers the plot: light enough that shapes laid over each other all stay readable.
const COVER: f32 = 0.28;
/// The distance between the columns a shape or a curve is drawn at, in points.
const COLUMN: f32 = 1.0;
/// The room between a band's name and the edge of its disc, and the least radius of one.
const PAD: f32 = 4.0;
const RADIUS: f32 = 8.0;
/// The ring that parts a disc from the curve and from a disc beside it.
const PART: f32 = 1.5;
/// The dashes of the ring of a band that is off.
const DASHES: usize = 8;

/// The part of the plot its axes span: 20 Hz to 20 kHz across, `gain` decibels up and down from the middle.
pub(super) struct Graph {
    area: Rect,
    hz: (f32, f32),
    gain: f32,
    /// A narrow window's: fewer lines and numbers, and a plain disc without a name.
    small: bool,
}

impl Graph {
    /// The axes of the plot drawn in `plot`: it leaves half a node's hit square free on every side, so a node at an end
    /// shows whole. `None` while the plot shows no nodes.
    pub(super) fn new(plot: Rect, nodes: &[NodeOutput], hz: (f32, f32), gain: f32, small: bool) -> Option<Self> {
        let margin = nodes.first()?.edit.response.rect.width() / 2.0;
        let area = plot.shrink(margin);
        area.is_positive().then_some(Self { area, hz, gain, small })
    }

    /// The plot's place in `frame`, with room beside it for its scales.
    pub(super) fn place(frame: Rect, small: bool) -> Rect {
        if small {
            return Rect::from_min_max(frame.min + vec2(18.0, -2.5), frame.max - vec2(-2.0, 9.5));
        }
        Rect::from_min_max(frame.min + vec2(28.0, 0.0), frame.max - vec2(2.0, 12.0))
    }

    /// The sunken surface in `frame`, and the lines of the scales with their numbers beside the plot.
    pub(super) fn scales(&self, painter: &Painter, frame: Rect, skin: Option<&Skin>) {
        let t = Tokens::current();
        let edge = if skin.is_some() { Stroke::NONE } else { Stroke::new(1.0, t.border) };
        painter.rect(frame, 4.0, t.slot_bg, edge, StrokeKind::Inside);
        let font = regular(if self.small { 10.0 } else { 10.5 });
        let font = skin.map_or(font.clone(), |skin| skin.font(font));
        let (levels, tones, aside): (&[f32], &[f32], f32) = if self.small {
            (&[24.0, 12.0, 0.0, -12.0, -24.0], &[100.0, 1000.0, 10_000.0], 5.0)
        } else {
            (&[18.0, 12.0, 6.0, 0.0, -6.0, -12.0, -18.0], &[50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0], 7.0)
        };
        let grid = Stroke::new(1.0, t.text_dim.gamma_multiply(0.4));
        for db in levels.iter().copied() {
            let y = self.y(db);
            painter.hline(self.area.x_range(), painter.round_to_pixel_center(y), grid);
            if self.small && db.abs() == 12.0 {
                continue;
            }
            let sign = if db > 0.0 {
                "+"
            } else if db < 0.0 {
                "−"
            } else {
                ""
            };
            let number = format!("{sign}{}", db.abs());
            painter.text(pos2(self.area.left() - aside, y), Align2::RIGHT_CENTER, number, font.clone(), t.text);
        }
        for hz in tones.iter().copied() {
            let x = self.x(hz);
            painter.vline(painter.round_to_pixel_center(x), self.area.y_range(), grid);
            let number = if hz < 1000.0 { format!("{hz}") } else { format!("{}k", hz / 1000.0) };
            painter.text(pos2(x, self.area.bottom() + 11.0), Align2::CENTER_CENTER, number, font.clone(), t.text);
        }
    }

    fn x(&self, hz: f32) -> f32 {
        let share = (hz / self.hz.0).ln() / (self.hz.1 / self.hz.0).ln();
        self.area.left() + share.clamp(0.0, 1.0) * self.area.width()
    }

    fn y(&self, db: f32) -> f32 {
        self.area.center().y - (db / self.gain).clamp(-1.0, 1.0) * self.area.height() / 2.0
    }

    /// The frequency and the gain at `pos`, or at the nearest place on the axes.
    fn value_at(&self, pos: Pos2) -> [f64; 2] {
        let across = ((pos.x - self.area.left()) / self.area.width()).clamp(0.0, 1.0);
        let up = ((self.area.center().y - pos.y) / (self.area.height() / 2.0)).clamp(-1.0, 1.0);
        [f64::from(self.hz.0 * (self.hz.1 / self.hz.0).powf(across)), f64::from(up * self.gain)]
    }

    /// The level of `curve` at each column from the left edge to the right; `curve` takes the share of the way along.
    fn levels(&self, curve: impl Fn(f32) -> f32) -> Vec<(f32, f32)> {
        let columns = (self.area.width() / COLUMN).ceil().max(1.0) as usize;
        (0..=columns)
            .map(|i| {
                let share = i as f32 / columns as f32;
                (self.area.left() + share * self.area.width(), curve(share))
            })
            .collect()
    }

    /// A line through the levels `shown` accepts, in pieces where it leaves some out.
    fn line(painter: &Painter, levels: &[(f32, f32)], y: impl Fn(f32) -> f32, shown: impl Fn(f32) -> bool, stroke: Stroke) {
        for run in levels.split(|(_, db)| !shown(*db)).filter(|run| run.len() > 1) {
            painter.add(Shape::line(run.iter().map(|(x, db)| pos2(*x, y(*db))).collect(), stroke));
        }
    }

    /// Fills between 0 dB and `curve` in `color`. The edge is drawn only where the curve is: not along 0 dB, where the
    /// band does nothing, nor along the end of the axis it goes past.
    pub(super) fn band(&self, painter: &Painter, color: Color32, curve: impl Fn(f32) -> f32) {
        let levels = self.levels(curve);
        let fill = color.gamma_multiply(COVER);
        let mut mesh = Mesh::default();
        for (x, db) in &levels {
            mesh.colored_vertex(pos2(*x, self.y(0.0)), fill);
            mesh.colored_vertex(pos2(*x, self.y(*db)), fill);
        }
        for i in (0..levels.len().saturating_sub(1) as u32).map(|i| i * 2) {
            mesh.add_triangle(i, i + 1, i + 2);
            mesh.add_triangle(i + 1, i + 2, i + 3);
        }
        painter.add(mesh);
        let flat = self.gain / self.area.height();
        Self::line(painter, &levels, |db| self.y(db), |db| db.abs() > flat && db.abs() < self.gain, Stroke::new(1.0, color));
    }

    /// The curve of every band together, in the text's ink: it is no one band's.
    pub(super) fn curve(&self, painter: &Painter, curve: impl Fn(f32) -> f32) {
        let levels = self.levels(curve);
        Self::line(painter, &levels, |db| self.y(db), |db| db.abs() <= self.gain, Stroke::new(2.2, Tokens::current().text));
    }

    /// The band's disc over its node, with its short name `name`; dashed and without its colour while the band is off, so
    /// its state is more than a shade. Returns the square the disc fills.
    pub(super) fn node(&self, painter: &Painter, node: &NodeOutput, name: &str, color: Option<Color32>) -> Rect {
        let t = Tokens::current();
        // Where this pass of a drag left it, which the parameters follow after it.
        let center = match node.edit.value() {
            Some([Mixed::Same(hz), Mixed::Same(db)]) => pos2(self.x(*hz as f32), self.y(*db as f32)),
            _ => node.edit.response.rect.center(),
        };
        let ink = color.map_or(t.text, |color| t.text_on(color));
        let name = if self.small { String::new() } else { name.to_owned() };
        let words = painter.layout_no_wrap(name, bold(10.0), ink);
        let radius = if self.small { 7.0 } else { (words.size().max_elem() / 2.0 + PAD).max(RADIUS) };
        // A light rim in a light theme, a dark one in a dark theme; one that is off lets only the plot's surface through.
        let rim = if color.is_none() {
            t.slot_bg
        } else if is_light() {
            t.slot_face[0]
        } else {
            t.border
        };
        painter.circle_filled(center, radius + PART, rim);
        match color {
            Some(color) => {
                painter.circle_filled(center, radius, color);
            }
            None => ring(painter, center, radius, Stroke::new(1.5, ink)),
        }
        painter.galley(Align2::CENTER_CENTER.anchor_size(center, words.size()).min, words, ink);
        if node.edit.response.has_focus() {
            painter.circle_stroke(center, radius + PART + 1.0, Stroke::new(2.0, t.text));
        }
        Rect::from_center_size(center, Vec2::splat(2.0 * radius))
    }
}

/// A drag that began on a band's rim.
#[derive(Clone, Copy)]
struct RimDrag {
    /// Where the pointer pressed, and from there to the middle of the disc, so the disc does not jump under the pointer.
    press: Pos2,
    grip: Vec2,
    /// The band's frequency and gain when the drag began.
    before: [f64; 2],
    /// The axes (frequency, gain) the pointer has left the press along: the drag sets only those, and what changes the
    /// others from elsewhere in the meantime stays.
    owned: [bool; 2],
    /// The last pass the drag was seen in.
    pass: u64,
}

impl RimDrag {
    /// This drag with the pointer at `pos`: the axes it has left the press along are the drag's.
    fn reach(self, pos: Pos2) -> Self {
        let moved = pos - self.press;
        Self { owned: [self.owned[0] || moved.x != 0.0, self.owned[1] || moved.y != 0.0], ..self }
    }

    /// The frequency and the gain with the pointer at `pos`, after [`reach`](Self::reach)ing it; `now` is what the band
    /// holds. An axis the pointer never left keeps what the band holds. Along one it is back on, a value is the one the
    /// drag began with, not that one as the position's rounding gives it.
    fn value_at(&self, graph: &Graph, pos: Pos2, now: [f64; 2]) -> [f64; 2] {
        let [hz, db] = graph.value_at(pos + self.grip);
        let moved = pos - self.press;
        let axis = |i: usize, value: f64, moved: f32| {
            if !self.owned[i] {
                now[i]
            } else if moved == 0.0 {
                self.before[i]
            } else {
                value
            }
        };
        [axis(0, hz, moved.x), axis(1, db, moved.y)]
    }

    /// Where a drag that is called off puts the band back: the value the drag began with on the axes it moved, and what the
    /// band holds (`now`) on the others, so a change made to those from elsewhere in the meantime stays.
    fn restore(&self, now: [f64; 2]) -> [f64; 2] {
        [0, 1].map(|i| if self.owned[i] { self.before[i] } else { now[i] })
    }
}

/// The part of a band's disc outside the plot's own node, which is a small square whatever the disc's name needs. It lies
/// under the nodes, so a node still takes the pointer over itself, and hands what the pointer does on it to its node.
pub(super) struct Rim {
    id: Id,
    response: Option<Response>,
}

impl Rim {
    /// The rim named `id`, where the last pass drew its disc. Made before the plot, to lie under its nodes.
    pub(super) fn under(ui: &Ui, id: Id) -> Self {
        let disc = ui.data(|d| d.get_temp::<Rect>(id));
        // The node is the control the keyboard and screen readers reach, so the rim takes no focus.
        let response = disc.map(|disc| ui.interact(disc, id, Sense::CLICK | Sense::DRAG).on_hover_cursor(CursorIcon::Move));
        Self { id, response }
    }

    /// Notes where this pass drew the disc.
    pub(super) fn drawn(&self, ui: &Ui, disc: Rect) {
        ui.data_mut(|d| d.insert_temp(self.id, disc));
    }

    /// Adds to `node` what the pointer did on the rim: a drag, a double click or the wheel. `now` is the
    /// band's frequency and gain, and `keep` holds a value inside its ranges. Returns whether a drag of the rim, not the
    /// node, made the edits of `node` in this pass: its values are not on the node's grid.
    pub(super) fn hand_on(&self, ui: &Ui, graph: &Graph, node: &mut NodeOutput, now: [f64; 2], keep: impl Fn([f64; 2]) -> [f64; 2]) -> bool {
        let Some(rim) = &self.response else { return false };
        if rim.clicked() || rim.drag_started_by(PointerButton::Primary) {
            node.edit.response.request_focus();
        }
        node.toggled |= rim.double_clicked();
        // As over the node, a press comes first: scrolling past a band changes nothing.
        if rim.contains_pointer() && !node.edit.response.contains_pointer() && node.edit.response.has_focus() {
            node.wheel += notches(ui);
        }
        let (events, shown) = self.dragged(ui, rim, graph, now, keep);
        // The node keeps its own square: the disc is painted round the middle of it.
        let response = node.edit.response.union(rim.clone()).with_new_rect(node.edit.response.rect);
        if events.is_empty() {
            node.edit.response = response;
            false
        } else {
            node.edit = EditResponse::lifted(response, events, shown.map(|value| Mixed::Same(Arc::new(value.map(Mixed::Same)))));
            true
        }
    }

    /// The edits a drag of the rim makes in this pass, as the node's own drag reports them, and the value they leave.
    fn dragged(
        &self,
        ui: &Ui,
        rim: &Response,
        graph: &Graph,
        now: [f64; 2],
        keep: impl Fn([f64; 2]) -> [f64; 2],
    ) -> (EditEvents<[Mixed<f64>; 2]>, Option<[f64; 2]>) {
        let id = self.id.with("drag");
        let gesture = GestureId::new(self.id.value());
        let pass = ui.ctx().cumulative_pass_nr();
        let mut events = EditEvents::new();
        let started = rim.drag_started_by(PointerButton::Primary);
        if started && let Some(press) = ui.input(|i| i.pointer.press_origin()) {
            let drag = RimDrag { press, grip: pos2(graph.x(now[0] as f32), graph.y(now[1] as f32)) - press, before: now, owned: [false; 2], pass };
            ui.data_mut(|d| d.insert_temp(id, drag));
            events.push(EditEvent::begin(gesture, Mixed::Same(drag.before.map(Mixed::Same)), Arc::from(""), None));
        }
        let Some(drag) = ui.data(|d| d.get_temp::<RimDrag>(id)) else { return (events, None) };
        // The window was closed in the middle of the drag: that ended it, and the band stays where it was left.
        if pass > drag.pass + 1 {
            ui.data_mut(|d| d.remove::<RimDrag>(id));
            return (events, None);
        }
        let before = Mixed::Same(drag.before.map(Mixed::Same));
        let drag = rim.interact_pointer_pos().map_or(drag, |pos| drag.reach(pos));
        let to = rim.interact_pointer_pos().map(|pos| keep(drag.value_at(graph, pos, now)));
        let back = drag.restore(now);
        if rim.dragged_by(PointerButton::Primary) {
            let to = to.unwrap_or(back);
            ui.data_mut(|d| d.insert_temp(id, RimDrag { pass, ..drag }));
            events.push(EditEvent::update(gesture, to.map(Mixed::Same)));
            return (events, Some(to));
        }
        ui.data_mut(|d| d.remove::<RimDrag>(id));
        // egui ends a drag on Escape while the button is still down; the key itself is taken by then.
        let (released, held) = ui.input(|i| (i.pointer.primary_released(), i.pointer.primary_down()));
        match to.filter(|_| released) {
            Some(to) => {
                events.push(EditEvent::commit(gesture, before, to.map(Mixed::Same)));
                (events, Some(to))
            }
            // Escape, or the pointer was taken away: the band goes back.
            None => {
                let reason = if held { CancelReason::Escape } else { CancelReason::Blur };
                events.push(EditEvent::cancel(gesture, reason, Some(Mixed::Same(back.map(Mixed::Same)))));
                (events, Some(back))
            }
        }
    }
}

/// The wheel's notches in this pass, up counting as more; at least one for each turn, as over a node.
fn notches(ui: &Ui) -> i32 {
    ui.input(|i| {
        let turn = |event: &Event| match event {
            Event::MouseWheel { unit, delta, .. } if delta.y != 0.0 => {
                let lines = if *unit == MouseWheelUnit::Point { 0.0 } else { delta.y.abs().trunc() };
                Some(lines.max(1.0) as i32 * delta.y.signum() as i32)
            }
            _ => None,
        };
        i.events.iter().filter_map(turn).sum()
    })
}

/// A dashed ring, of whole dashes all the way round.
fn ring(painter: &Painter, center: Pos2, radius: f32, stroke: Stroke) {
    let turn = std::f32::consts::TAU / DASHES as f32;
    for dash in 0..DASHES {
        let arc = (0..=6).map(|i| center + radius * Vec2::angled(turn * (dash as f32 + i as f32 / 12.0)));
        painter.add(Shape::line(arc.collect(), stroke));
    }
}
