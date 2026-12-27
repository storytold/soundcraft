//! Selecting in the picture: the tools, the wheel and moving the view by hand.

use super::view::Frame;
use super::{Document, Tool};
use crate::SoundApp;
use egui::{CursorIcon, PointerButton, Pos2, Rect, Response, Ui};
use soundcraft_dsp::spectral::{Selection, Shape, Spot, alike};

/// A selection being drawn.
pub(super) struct Drag {
    from: Spot,
    path: Vec<Spot>,
    last: Pos2,
    /// It adds to what is selected.
    add: bool,
}

/// The points between two of a drawn line.
const FINE: f32 = 3.0;

fn shape(tool: Tool, d: &Drag, now: Spot, r: Rect, view: &Frame, brush: f64) -> Shape {
    let ((_, end), (_, highest)) = view.whole;
    let highest = highest * 2.0;
    match tool {
        Tool::Box | Tool::Wand => Shape::Box(edges(d.from, view, now).0, edges(d.from, view, now).1),
        Tool::Time => Shape::Box(Spot { hz: 0.0, ..d.from }, Spot { hz: highest, ..now }),
        Tool::Band => Shape::Box(Spot { at: 0.0, ..d.from }, Spot { at: end, ..now }),
        Tool::Lasso => Shape::Lasso(d.path.clone()),
        Tool::Brush => {
            let (seconds, octaves) = view.per_point(r);
            Shape::Brush { path: d.path.clone(), seconds: seconds * brush, octaves: octaves * brush }
        }
    }
}

/// The corners, of which one at the top or bottom of all there is takes in what isn't shown past it.
fn edges(a: Spot, view: &Frame, b: Spot) -> (Spot, Spot) {
    let (low, high) = view.whole.1;
    let past = |s: Spot| match s.hz {
        hz if hz <= low * 1.001 => Spot { hz: 0.0, ..s },
        hz if hz >= high * 0.999 => Spot { hz: high * 2.0, ..s },
        _ => s,
    };
    (past(a), past(b))
}

impl Document {
    /// What is selected, with what is being drawn.
    pub(super) fn shown_selection(&self, tool: Tool, r: Rect, brush: f64, pointer: Option<Pos2>) -> Selection {
        let Some((d, p)) = self.drag.as_ref().zip(pointer) else { return self.selection.clone() };
        let mut all = self.selection.clone();
        if !d.add {
            all.shapes.clear();
        }
        all.shapes.push(shape(tool, d, self.view.spot(r, p), r, &self.view, brush));
        all
    }
}

pub(super) fn handle(app: &mut SoundApp, ui: &Ui, r: Rect, resp: &Response) {
    wheel(app, ui, r, resp);
    let s = &mut app.spectral;
    let (tool, brush, reach, detail) = (s.tool, s.brush, s.reach, s.detail);
    let Some(doc) = &mut s.doc else { return };
    if resp.dragged_by(PointerButton::Middle) || resp.dragged_by(PointerButton::Secondary) {
        let (seconds, octaves) = doc.view.per_point(r);
        let by = resp.drag_delta();
        doc.view.pan(-f64::from(by.x) * seconds, f64::from(by.y) * octaves);
        ui.set_cursor_icon(CursorIcon::Grabbing);
        return;
    }
    if resp.hovered() {
        ui.set_cursor_icon(if tool == Tool::Brush { CursorIcon::None } else { CursorIcon::Crosshair });
    }
    let add = ui.input(|i| i.modifiers.shift);
    let Some(p) = resp.interact_pointer_pos() else {
        doc.drag = None;
        return;
    };
    let now = doc.view.spot(r, p);
    if resp.clicked_by(PointerButton::Primary) {
        if tool == Tool::Wand {
            let found = alike(&doc.sound, doc.rate, detail.size(&doc.view, doc.rate), now, reach as f32, doc.view.time);
            match found {
                Some(found) => doc.select(found, add),
                None if !add => doc.selection.shapes.clear(),
                None => {}
            }
        } else {
            doc.cursor = now.at;
            if !add {
                doc.selection.shapes.clear();
            }
        }
        return;
    }
    if tool == Tool::Wand {
        return;
    }
    if resp.drag_started_by(PointerButton::Primary) {
        let from = ui.input(|i| i.pointer.press_origin()).unwrap_or(p);
        let from = doc.view.spot(r, from);
        doc.drag = Some(Drag { from, path: vec![from], last: p, add });
    }
    let Some(d) = &mut doc.drag else { return };
    if d.last.distance(p) >= FINE {
        d.path.push(now);
        d.last = p;
    }
    if resp.drag_stopped() {
        d.path.push(now);
        if let Some(d) = doc.drag.take() {
            let drawn = shape(tool, &d, now, r, &doc.view, brush);
            doc.select(drawn, d.add);
            if let Some((from, _)) = doc.selection.extent() {
                doc.cursor = from.max(0.0);
            }
        }
    }
}

/// The wheel moves in time; with Ctrl it zooms in time, with Alt in frequencies, with Shift it moves in them.
fn wheel(app: &mut SoundApp, ui: &Ui, r: Rect, resp: &Response) {
    let Some(p) = resp.hover_pos() else { return };
    let Some(doc) = &mut app.spectral.doc else { return };
    let (zoom, by, m) = ui.ctx().input_mut(|i| (i.zoom_delta(), std::mem::take(&mut i.smooth_scroll_delta), i.modifiers));
    let spot = doc.view.spot(r, p);
    if (zoom - 1.0).abs() > 1e-4 {
        doc.view.zoom_time(1.0 / f64::from(zoom), spot.at);
    }
    let (seconds, octaves) = doc.view.per_point(r);
    if by == egui::Vec2::ZERO {
        return;
    }
    if m.alt {
        doc.view.zoom_hz(f64::from(-(by.x + by.y) * 0.004).exp(), spot.hz);
    } else if m.shift {
        doc.view.pan(0.0, f64::from(by.x + by.y) * octaves);
    } else {
        doc.view.pan(-f64::from(by.x + by.y) * seconds, 0.0);
    }
}
