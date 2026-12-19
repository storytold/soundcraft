//! The editor's glyphs, drawn in code: a band type's shape, a place's two circles, the undo and
//! redo arrows, a cross and a small down triangle.

use egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};

use super::al;

/// Appends a cubic Bézier from `a` to `d` (controls `b`, `c`), its start left out.
fn cubic(v: &mut Vec<Pos2>, a: Pos2, b: Pos2, c: Pos2, d: Pos2) {
    for i in 1..=12 {
        let t = i as f32 / 12.0;
        let u = 1.0 - t;
        let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        v.push(pos2(w[0] * a.x + w[1] * b.x + w[2] * c.x + w[3] * d.x, w[0] * a.y + w[1] * b.y + w[2] * c.y + w[3] * d.y));
    }
}

/// A band type's shape in a 32 x 20 box: bell, low shelf, high shelf, low cut, high cut, notch,
/// band pass.
fn type_path(kind: i32) -> Vec<Pos2> {
    let pt = |x: f32, y: f32| pos2(x, y);
    let mut v = Vec::new();
    match kind {
        0 => {
            v.push(pt(2.0, 15.0));
            cubic(&mut v, pt(2.0, 15.0), pt(8.0, 15.0), pt(10.0, 4.0), pt(16.0, 4.0));
            cubic(&mut v, pt(16.0, 4.0), pt(22.0, 4.0), pt(24.0, 15.0), pt(30.0, 15.0));
        }
        1 => {
            v.push(pt(2.0, 5.0));
            cubic(&mut v, pt(2.0, 5.0), pt(10.0, 5.0), pt(12.0, 14.0), pt(18.0, 14.0));
            v.push(pt(30.0, 14.0));
        }
        2 => {
            v.push(pt(2.0, 14.0));
            v.push(pt(14.0, 14.0));
            cubic(&mut v, pt(14.0, 14.0), pt(20.0, 14.0), pt(22.0, 5.0), pt(30.0, 5.0));
        }
        3 => {
            v.push(pt(4.0, 18.0));
            cubic(&mut v, pt(4.0, 18.0), pt(8.0, 18.0), pt(10.0, 4.0), pt(16.0, 4.0));
            v.push(pt(30.0, 4.0));
        }
        4 => {
            v.push(pt(2.0, 4.0));
            v.push(pt(16.0, 4.0));
            cubic(&mut v, pt(16.0, 4.0), pt(22.0, 4.0), pt(24.0, 18.0), pt(28.0, 18.0));
        }
        5 => v.extend([pt(2.0, 6.0), pt(12.0, 6.0), pt(16.0, 17.0), pt(20.0, 6.0), pt(30.0, 6.0)]),
        _ => v.extend([pt(2.0, 16.0), pt(12.0, 16.0), pt(16.0, 4.0), pt(20.0, 16.0), pt(30.0, 16.0)]),
    }
    v
}

/// `points` scaled to fit `area`, keeping their aspect, centred.
fn fit(points: &[Pos2], area: Rect) -> Vec<Pos2> {
    let b = Rect::from_points(points);
    let s = (area.width() / b.width().max(1e-3)).min(area.height() / b.height().max(1e-3));
    let off = area.center() - b.center() * s;
    points.iter().map(|p| (p.to_vec2() * s + off).to_pos2()).collect()
}

/// A band type's shape in `area`.
pub(super) fn draw_type(p: &Painter, kind: i32, area: Rect, col: Color32) {
    let pts = fit(&type_path(kind), area.shrink(1.0));
    let w = (2.0 * area.width() / 32.0).max(1.0);
    p.add(Shape::line(pts, Stroke::new(w, col)));
}

/// A place's glyph in `area`: two overlapping circles (left and right), with the part the place
/// works on filled: Stereo neither, Left or Right one circle, Mid their overlap, Side the rest.
pub(super) fn draw_place(p: &Painter, place: i32, area: Rect, col: Color32) {
    let a = area.shrink(1.0);
    let s = (a.width() / 32.0).min(a.height() / 20.0);
    let off = a.center() - vec2(16.0, 10.0) * s;
    let tp = |x: f32, y: f32| pos2(off.x + x * s, off.y + y * s);
    let stroke = (2.0 * s).max(1.0);
    let (l, r, rad) = (tp(12.0, 10.0), tp(20.0, 10.0), 6.0 * s);
    // The filled parts, column by column: each circle's half height at x.
    let half = |c: Pos2, x: f32| {
        let d = rad * rad - (x - c.x) * (x - c.x);
        if d > 0.0 { d.sqrt() } else { -1.0 }
    };
    let mut mesh = Mesh::default();
    let mut quad = |x0: f32, x1: f32, y0: f32, y1: f32| {
        if y1 <= y0 {
            return;
        }
        let i = mesh.vertices.len() as u32;
        mesh.colored_vertex(pos2(x0, y0), col);
        mesh.colored_vertex(pos2(x1, y0), col);
        mesh.colored_vertex(pos2(x1, y1), col);
        mesh.colored_vertex(pos2(x0, y1), col);
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i, i + 2, i + 3);
    };
    let step = 0.5;
    let mut x = l.x - rad;
    while x < r.x + rad {
        let xm = x + step * 0.5;
        let (hl, hr) = (half(l, xm), half(r, xm));
        let cy = l.y;
        match place {
            1 if hl > 0.0 => quad(x, x + step, cy - hl, cy + hl),
            2 if hr > 0.0 => quad(x, x + step, cy - hr, cy + hr),
            3 if hl > 0.0 && hr > 0.0 => {
                let h = hl.min(hr);
                quad(x, x + step, cy - h, cy + h);
            }
            4 => {
                let (hi, lo) = (hl.max(hr), hl.min(hr));
                if hi > 0.0 {
                    if lo > 0.0 {
                        quad(x, x + step, cy - hi, cy - lo);
                        quad(x, x + step, cy + lo, cy + hi);
                    } else {
                        quad(x, x + step, cy - hi, cy + hi);
                    }
                }
            }
            _ => {}
        }
        x += step;
    }
    p.add(Shape::mesh(mesh));
    let (la, ra) = match place {
        1 => (1.0, 0.35),
        2 => (0.35, 1.0),
        _ => (1.0, 1.0),
    };
    p.circle_stroke(l, rad, Stroke::new(stroke, al(col, la)));
    p.circle_stroke(r, rad, Stroke::new(stroke, al(col, ra)));
}

/// The undo arrow (turning left) or, with `redo`, its mirror.
pub(super) fn turn_arrow(p: &Painter, r: Rect, redo: bool, col: Color32) {
    let c = r.center();
    let flip = if redo { -1.0 } else { 1.0 };
    let rad = 5.0;
    // An arc over the top from the right to the left, then the head at its left end.
    let arc: Vec<Pos2> = (0..=16)
        .map(|i| {
            let a = std::f32::consts::PI * (i as f32 / 16.0);
            pos2(c.x + flip * rad * a.cos(), c.y + 2.0 - rad * a.sin())
        })
        .collect();
    let end = arc.last().copied().unwrap_or(c);
    p.add(Shape::line(arc, Stroke::new(1.5, col)));
    p.add(Shape::convex_polygon(vec![end + vec2(0.0, 3.5), end + vec2(-3.0 * flip, -1.0), end + vec2(3.0 * flip, -1.0)], col, Stroke::NONE));
}

/// A cross of half size `h` at `c`.
pub(super) fn cross(p: &Painter, c: Pos2, h: f32, col: Color32) {
    let s = Stroke::new(1.4, col);
    p.line_segment([c + vec2(-h, -h), c + vec2(h, h)], s);
    p.line_segment([c + vec2(-h, h), c + vec2(h, -h)], s);
}
