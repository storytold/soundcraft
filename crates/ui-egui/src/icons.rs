//! Icons drawn procedurally with the egui painter. Original SoundCraft artwork (MIT OR Apache-2.0);
//! no image files and nothing derived from any other product's icons.

use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};
use std::f32::consts::FRAC_PI_2;

fn p(r: Rect, x: f32, y: f32) -> Pos2 {
    pos2(r.min.x + r.width() * x, r.min.y + r.height() * y)
}

/// An open line through `pts`, with round ends when it is thick. On a thin line the soft edges of a cap and of the line
/// add up to a knob.
fn line(painter: &Painter, pts: Vec<Pos2>, s: Stroke) {
    if s.width >= 1.8 {
        for end in [pts.first(), pts.last()].into_iter().flatten() {
            painter.circle_filled(*end, s.width * 0.5, s.color);
        }
    }
    painter.add(Shape::line(pts, s));
}

/// Points along an arc around `o`, from angle `from` to `to` in radians, clockwise from the right.
fn arc(o: Pos2, radius: f32, from: f32, to: f32) -> impl Iterator<Item = Pos2> {
    let n = ((to - from).abs() * 5.0).ceil() as usize;
    (0..=n).map(move |i| from + (to - from) * i as f32 / n as f32).map(move |a| o + vec2(a.cos(), a.sin()) * radius)
}

/// A filled convex shape through `pts`, each corner rounded off over the length `soft`.
fn solid(painter: &Painter, pts: &[Pos2], soft: f32, c: Color32) {
    let n = pts.len();
    let mut out = Vec::with_capacity(n * 5);
    for (i, &at) in pts.iter().enumerate() {
        let (a, b) = (at + (pts[(i + n - 1) % n] - at).normalized() * soft, at + (pts[(i + 1) % n] - at).normalized() * soft);
        // A quadratic curve from one side to the other, pulled towards the corner.
        out.extend((0..=4).map(|k| k as f32 / 4.0).map(|t| a.lerp(at, t).lerp(at.lerp(b, t), t)));
    }
    painter.add(Shape::convex_polygon(out, c, Stroke::NONE));
}

/// A solid arrowhead with its tip at `(x, y)`, `len` long and pointing right, or left when `len` is negative.
fn head(painter: &Painter, r: Rect, (x, y): (f32, f32), len: f32, half: f32, c: Color32) {
    solid(painter, &[p(r, x, y), p(r, x - len, y + half), p(r, x - len, y - half)], r.width() * 0.06, c);
}

/// Two links of a chain, side by side around the height `y`, each reaching into the other.
fn chain(painter: &Painter, r: Rect, y: f32, s: Stroke) {
    let (half, radius) = (r.width() * 0.09, r.width() * 0.15);
    for x in [0.33, 0.67] {
        let o = p(r, x, y);
        let left = arc(o - vec2(half, 0.0), radius, FRAC_PI_2, 3.0 * FRAC_PI_2);
        let right = arc(o + vec2(half, 0.0), radius, -FRAC_PI_2, FRAC_PI_2);
        painter.add(Shape::closed_line(left.chain(right).collect(), s));
    }
}

const PENCIL_TIP: egui::Vec2 = vec2(0.12, 0.88);

/// Keep the toolbar artwork anchored to the sample under the pointer.
pub(crate) fn pencil_cursor(ctx: &egui::Context, tip: Pos2) {
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("automation_pencil_cursor")));
    let size = 24.0;
    let rect = Rect::from_min_size(tip - PENCIL_TIP * size, vec2(size, size));
    // The lane may contain either light or dark clips, regardless of theme.
    for delta in [vec2(-1.0, 0.0), vec2(1.0, 0.0), vec2(0.0, -1.0), vec2(0.0, 1.0)] {
        draw(&painter, rect.translate(delta), "pencil", Color32::BLACK);
    }
    draw(&painter, rect, "pencil", Color32::WHITE);
    ctx.set_cursor_icon(egui::CursorIcon::None);
}

/// The pointer where a drag pulls out a crossfade: two crossing fades, centred on `at`.
pub(crate) fn crossfade_cursor(ctx: &egui::Context, at: Pos2) {
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("crossfade_cursor")));
    let r = Rect::from_center_size(at, vec2(18.0, 12.0));
    let lines = [[r.left_bottom(), r.right_top()], [r.left_top(), r.right_bottom()]];
    // Dark around white, so it reads on light and dark clips.
    for stroke in [Stroke::new(4.5, Color32::BLACK), Stroke::new(2.0, Color32::WHITE)] {
        for line in lines {
            painter.line_segment(line, stroke);
        }
    }
    ctx.set_cursor_icon(egui::CursorIcon::None);
}

/// Draw icon `name` with colour `c` in the largest square centred in `r`, so a wide button doesn't stretch it.
pub fn draw(painter: &Painter, r: Rect, name: &str, c: Color32) {
    let side = r.width().min(r.height());
    let r = Rect::from_center_size(r.center(), vec2(side, side));
    let s = Stroke::new((r.width() / 14.0).clamp(1.2, 2.4), c);
    match name {
        "play" => {
            solid(painter, &[p(r, 0.26, 0.14), p(r, 0.86, 0.5), p(r, 0.26, 0.86)], r.width() * 0.1, c);
        }
        "pause" => {
            painter.rect_filled(Rect::from_min_max(p(r, 0.26, 0.22), p(r, 0.42, 0.78)), 1.0, c);
            painter.rect_filled(Rect::from_min_max(p(r, 0.58, 0.22), p(r, 0.74, 0.78)), 1.0, c);
        }
        "stop" => {
            painter.rect_filled(Rect::from_min_max(p(r, 0.2, 0.2), p(r, 0.8, 0.8)), r.width() * 0.08, c);
        }
        "record" => {
            painter.circle_filled(r.center(), r.width() * 0.32, c);
        }
        "rtz" => {
            painter.rect_filled(Rect::from_min_max(p(r, 0.18, 0.22), p(r, 0.29, 0.78)), r.width() * 0.04, c);
            head(painter, r, (0.35, 0.5), -0.47, 0.3, c);
        }
        "end" => {
            painter.rect_filled(Rect::from_min_max(p(r, 0.71, 0.22), p(r, 0.82, 0.78)), r.width() * 0.04, c);
            head(painter, r, (0.65, 0.5), 0.47, 0.3, c);
        }
        "rewind" => {
            head(painter, r, (0.1, 0.5), -0.38, 0.28, c);
            head(painter, r, (0.52, 0.5), -0.38, 0.28, c);
        }
        "ffwd" => {
            head(painter, r, (0.48, 0.5), 0.38, 0.28, c);
            head(painter, r, (0.9, 0.5), 0.38, 0.28, c);
        }
        "loop" => {
            // One turn of a racetrack: it starts right of the gap on top and ends in the arrowhead left of it.
            let radius = r.height() * 0.27;
            let right = arc(p(r, 0.65, 0.53), radius, -FRAC_PI_2, FRAC_PI_2);
            let left = arc(p(r, 0.35, 0.53), radius, FRAC_PI_2, 3.0 * FRAC_PI_2);
            line(painter, right.chain(left).chain([p(r, 0.4, 0.26)]).collect(), s);
            head(painter, r, (0.58, 0.26), 0.2, 0.15, c);
        }
        "zoom" => {
            painter.circle_stroke(p(r, 0.42, 0.42), r.width() * 0.26, s);
            line(painter, vec![p(r, 0.64, 0.64), p(r, 0.84, 0.84)], Stroke::new(s.width * 1.5, c));
        }
        "zoom_single" => {
            painter.circle_stroke(p(r, 0.4, 0.35), r.width() * 0.19, s);
            painter.line_segment([p(r, 0.53, 0.49), p(r, 0.7, 0.66)], Stroke::new(s.width * 1.6, c));
            painter.add(Shape::line(vec![p(r, 0.72, 0.61), p(r, 0.72, 0.81), p(r, 0.5, 0.81)], s));
            painter.add(Shape::convex_polygon(vec![p(r, 0.5, 0.7), p(r, 0.32, 0.81), p(r, 0.5, 0.92)], c, Stroke::NONE));
        }
        "zoom_toggle" => {
            // The corners of a view, around a waveform that fills it.
            for (x, y, dx, dy) in [(0.12, 0.18, 0.18, 0.18), (0.88, 0.18, -0.18, 0.18), (0.12, 0.82, 0.18, -0.18), (0.88, 0.82, -0.18, -0.18)] {
                line(painter, vec![p(r, x + dx, y), p(r, x, y), p(r, x, y + dy)], s);
            }
            for (x, h) in [(0.34, 0.1), (0.5, 0.22), (0.66, 0.1)] {
                line(painter, vec![p(r, x, 0.5 - h), p(r, x, 0.5 + h)], s);
            }
        }
        "trim" => {
            // A clip's edge, and the two ways to drag it.
            line(painter, vec![p(r, 0.5, 0.16), p(r, 0.5, 0.84)], s);
            for (tip, d) in [(0.08, -1.0), (0.92, 1.0)] {
                line(painter, vec![p(r, 0.5 + 0.14 * d, 0.5), p(r, tip - 0.2 * d, 0.5)], s);
                head(painter, r, (tip, 0.5), 0.22 * d, 0.17, c);
            }
        }
        "selector" => {
            // A text-style cursor between the bars of a waveform.
            line(painter, vec![p(r, 0.5, 0.16), p(r, 0.5, 0.84)], s);
            for y in [0.14, 0.86] {
                line(painter, vec![p(r, 0.38, y), p(r, 0.62, y)], s);
            }
            for (x, h) in [(0.1, 0.1), (0.26, 0.2), (0.74, 0.2), (0.9, 0.1)] {
                line(painter, vec![p(r, x, 0.5 - h), p(r, x, 0.5 + h)], s);
            }
        }
        "grabber" => {
            // An open hand: four fingers and a thumb on a solid palm.
            let finger = Stroke::new(r.width() * 0.1, c);
            for (x, top) in [(0.35, 0.25), (0.48, 0.16), (0.61, 0.19), (0.74, 0.31)] {
                line(painter, vec![p(r, x, 0.6), p(r, x, top)], finger);
            }
            line(painter, vec![p(r, 0.38, 0.76), p(r, 0.17, 0.54)], Stroke::new(r.width() * 0.12, c));
            solid(
                painter,
                &[p(r, 0.3, 0.52), p(r, 0.79, 0.52), p(r, 0.79, 0.74), p(r, 0.66, 0.9), p(r, 0.44, 0.9), p(r, 0.3, 0.76)],
                r.width() * 0.05,
                c,
            );
        }
        "scrubber" => {
            // A loudspeaker and its sound.
            painter.rect_filled(Rect::from_min_max(p(r, 0.1, 0.37), p(r, 0.32, 0.63)), r.width() * 0.04, c);
            solid(painter, &[p(r, 0.24, 0.39), p(r, 0.5, 0.16), p(r, 0.5, 0.84), p(r, 0.24, 0.61)], r.width() * 0.05, c);
            for radius in [0.18, 0.36] {
                line(painter, arc(p(r, 0.52, 0.5), r.width() * radius, -0.85, 0.85).collect(), s);
            }
        }
        "pencil" => {
            // On a slant: the point, the shaft, and the end cap apart from it.
            // This point is also the automation cursor's hotspot. Rounding it cuts the tip off at the sample being drawn.
            painter.add(Shape::convex_polygon(vec![p(r, PENCIL_TIP.x, PENCIL_TIP.y), p(r, 0.18, 0.64), p(r, 0.36, 0.82)], c, Stroke::NONE));
            solid(painter, &[p(r, 0.22, 0.6), p(r, 0.58, 0.24), p(r, 0.76, 0.42), p(r, 0.4, 0.78)], r.width() * 0.02, c);
            solid(painter, &[p(r, 0.64, 0.18), p(r, 0.71, 0.11), p(r, 0.89, 0.29), p(r, 0.82, 0.36)], r.width() * 0.04, c);
        }
        "speaker" => {
            painter.add(Shape::convex_polygon(
                vec![p(r, 0.2, 0.4), p(r, 0.34, 0.4), p(r, 0.52, 0.22), p(r, 0.52, 0.78), p(r, 0.34, 0.6), p(r, 0.2, 0.6)],
                c,
                Stroke::NONE,
            ));
        }
        "click" => {
            // A metronome: its case, the bar over its foot, and the arm swung to the right.
            let case = [(0.38, 0.12), (0.62, 0.12), (0.84, 0.88), (0.16, 0.88)].map(|(x, y)| p(r, x, y));
            painter.add(Shape::closed_line(case.to_vec(), s));
            painter.line_segment([p(r, 0.23, 0.66), p(r, 0.77, 0.66)], s);
            painter.line_segment([p(r, 0.48, 0.66), p(r, 0.76, 0.2)], s);
        }
        "clock" => {
            painter.circle_stroke(r.center(), r.width() * 0.34, s);
            line(painter, vec![p(r, 0.5, 0.29), p(r, 0.5, 0.5), p(r, 0.66, 0.6)], s);
        }
        "snowflake" => {
            // Three crossing arms, each end with its two twigs.
            for i in 0..6 {
                let arm = egui::Vec2::angled(FRAC_PI_2 / 3.0 * (2 * i) as f32 + FRAC_PI_2) * r.width();
                let o = r.center();
                painter.line_segment([o, o + arm * 0.46], s);
                for turn in [-1.0, 1.0] {
                    let twig = egui::emath::Rot2::from_angle(turn * FRAC_PI_2 / 2.0) * (arm * 0.17);
                    painter.line_segment([o + arm * 0.26, o + arm * 0.26 + twig], s);
                }
            }
        }
        "level" => {
            // The bars of a small waveform.
            for (i, h) in [0.12, 0.3, 0.44, 0.22, 0.38, 0.14].into_iter().enumerate() {
                let x = 0.1 + 0.16 * i as f32;
                painter.line_segment([p(r, x, 0.5 - h), p(r, x, 0.5 + h)], s);
            }
        }
        "link" => {
            chain(painter, r, 0.5, s);
        }
        "plus" => {
            line(painter, vec![p(r, 0.5, 0.22), p(r, 0.5, 0.78)], s);
            line(painter, vec![p(r, 0.22, 0.5), p(r, 0.78, 0.5)], s);
        }
        "search" => {
            painter.circle_stroke(p(r, 0.43, 0.43), r.width() * 0.24, s);
            painter.line_segment([p(r, 0.61, 0.61), p(r, 0.84, 0.84)], Stroke::new(s.width * 1.4, c));
        }
        "minus" => {
            line(painter, vec![p(r, 0.22, 0.5), p(r, 0.78, 0.5)], s);
        }
        "sections" => {
            // A strip's sections: a tall panel over two short ones.
            for (top, bottom) in [(0.12, 0.44), (0.54, 0.68), (0.78, 0.92)] {
                painter.rect_filled(Rect::from_min_max(p(r, 0.08, top), p(r, 0.92, bottom)), 1.0, c);
            }
        }
        "triangle_down" => {
            painter.add(Shape::convex_polygon(vec![p(r, 0.25, 0.35), p(r, 0.75, 0.35), p(r, 0.5, 0.68)], c, Stroke::NONE));
        }
        "note" => {
            // An eighth note: a tilted head, the stem and its flag.
            let o = p(r, 0.36, 0.76);
            let (long, short) = (vec2(0.17, -0.07) * r.width(), vec2(0.05, 0.12) * r.width());
            painter.add(Shape::convex_polygon(
                arc(Pos2::ZERO, 1.0, 0.0, 4.0 * FRAC_PI_2).skip(1).map(|a| o + long * a.x + short * a.y).collect(),
                c,
                Stroke::NONE,
            ));
            line(painter, vec![p(r, 0.52, 0.72), p(r, 0.52, 0.12)], s);
            line(painter, arc(p(r, 0.78, 0.14), r.width() * 0.26, 2.0 * FRAC_PI_2, FRAC_PI_2).collect(), s);
        }
        "quarter_note" => {
            painter.circle_filled(p(r, 0.36, 0.76), r.width() * 0.17, c);
            painter.line_segment([p(r, 0.5, 0.76), p(r, 0.5, 0.1)], s);
        }
        "piano_keys" => {
            // Four white keys in an outline, with three black keys over their top half.
            let keys = Rect::from_min_max(p(r, 0.14, 0.2), p(r, 0.86, 0.8));
            painter.rect_stroke(keys, 1.0, s, egui::StrokeKind::Inside);
            for x in [0.32, 0.5, 0.68] {
                painter.line_segment([p(r, x, 0.52), p(r, x, 0.8)], Stroke::new(s.width * 0.7, c));
                painter.rect_filled(Rect::from_min_max(p(r, x - 0.06, 0.2), p(r, x + 0.06, 0.54)), 0.0, c);
            }
        }
        "drum" => {
            // A drum from the side: its shell, the head on top, and two crossed sticks above it.
            let (cx, rx, ry) = (r.center().x, r.width() * 0.32, r.height() * 0.09);
            let top = p(r, 0.5, 0.52).y;
            let bottom = p(r, 0.5, 0.8).y;
            painter.add(Shape::convex_polygon(
                vec![pos2(cx - rx, top), pos2(cx + rx, top), pos2(cx + rx, bottom), pos2(cx - rx, bottom)],
                c,
                Stroke::NONE,
            ));
            painter.add(Shape::ellipse_filled(pos2(cx, bottom), vec2(rx, ry), c));
            painter.add(Shape::ellipse_stroke(pos2(cx, top), vec2(rx, ry), s));
            painter.line_segment([p(r, 0.24, 0.16), p(r, 0.6, 0.42)], s);
            painter.line_segment([p(r, 0.76, 0.16), p(r, 0.4, 0.42)], s);
        }
        "guitar" => {
            // A guitar on a slant: the body's two bouts, the neck, and the headstock at the top right.
            painter.circle_filled(p(r, 0.33, 0.68), r.width() * 0.2, c);
            painter.circle_filled(p(r, 0.47, 0.53), r.width() * 0.14, c);
            painter.line_segment([p(r, 0.47, 0.53), p(r, 0.78, 0.22)], Stroke::new(s.width * 1.3, c));
            painter.add(Shape::convex_polygon(vec![p(r, 0.74, 0.18), p(r, 0.84, 0.1), p(r, 0.9, 0.16), p(r, 0.8, 0.26)], c, Stroke::NONE));
        }
        "arrow" => {
            // A pointer arrow: its head and a short tail.
            painter.add(Shape::convex_polygon(vec![p(r, 0.3, 0.14), p(r, 0.3, 0.72), p(r, 0.44, 0.6), p(r, 0.72, 0.56)], c, Stroke::NONE));
            painter.line_segment([p(r, 0.44, 0.58), p(r, 0.58, 0.86)], Stroke::new(s.width * 1.4, c));
        }
        "eraser" => {
            // A block on a slant: the rubber end filled, the rest outlined, over a line it wipes.
            let tip = vec![p(r, 0.2, 0.62), p(r, 0.4, 0.42), p(r, 0.56, 0.58), p(r, 0.36, 0.78)];
            painter.add(Shape::convex_polygon(tip, c, Stroke::NONE));
            painter.add(Shape::closed_line(vec![p(r, 0.4, 0.42), p(r, 0.64, 0.18), p(r, 0.8, 0.34), p(r, 0.56, 0.58)], s));
            painter.line_segment([p(r, 0.36, 0.84), p(r, 0.86, 0.84)], s);
        }
        "gear" => {
            painter.circle_stroke(r.center(), r.width() * 0.2, s);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                let c0 = r.center() + vec2(a.cos(), a.sin()) * r.width() * 0.22;
                let c1 = r.center() + vec2(a.cos(), a.sin()) * r.width() * 0.34;
                painter.line_segment([c0, c1], Stroke::new(s.width * 1.4, c));
            }
        }
        "close" => {
            // A code-drawn close cross: no bundled UI font has U+2715 in every family.
            painter.line_segment([p(r, 0.3, 0.3), p(r, 0.7, 0.7)], s);
            painter.line_segment([p(r, 0.7, 0.3), p(r, 0.3, 0.7)], s);
        }
        "lock" => {
            painter.rect_filled(Rect::from_min_max(p(r, 0.22, 0.46), p(r, 0.78, 0.88)), r.width() * 0.08, c);
            let (x, y, w) = (r.center().x, r.min.y + r.height() * 0.46, r.width() * 0.19);
            let arc: Vec<Pos2> =
                (0..=12).map(|i| std::f32::consts::PI * i as f32 / 12.0).map(|a| pos2(x - w * a.cos(), y - w * 1.4 * a.sin())).collect();
            painter.add(Shape::line(arc, s));
        }
        "wave" => {
            // One and a half turns of a sine.
            let turn = |t: f32| p(r, 0.08 + 0.84 * t, 0.5 - 0.25 * (t * 6.0 * FRAC_PI_2).sin());
            line(painter, (0..=32).map(|i| turn(i as f32 / 32.0)).collect(), s);
        }
        "tab_transient" => {
            // An arrow up to the attack of a sound that dies away.
            line(painter, vec![p(r, 0.06, 0.5), p(r, 0.22, 0.5)], s);
            head(painter, r, (0.42, 0.5), 0.24, 0.18, c);
            for (x, h) in [(0.54, 0.36), (0.68, 0.24), (0.81, 0.14), (0.94, 0.06)] {
                line(painter, vec![p(r, x, 0.5 - h), p(r, x, 0.5 + h)], s);
            }
        }
        "link_track" => {
            // The link chain under two track rows, so the track link reads apart from the timeline link's plain chain.
            for y in [0.14, 0.34] {
                line(painter, vec![p(r, 0.12, y), p(r, 0.88, y)], s);
            }
            chain(painter, r, 0.72, s);
        }
        "track_to_editor" => {
            // A track row above, the editor below, and the line that ties them.
            painter.line_segment([p(r, 0.12, 0.2), p(r, 0.88, 0.2)], s);
            painter.line_segment([p(r, 0.5, 0.2), p(r, 0.5, 0.56)], s);
            painter.rect_stroke(Rect::from_min_max(p(r, 0.12, 0.56), p(r, 0.88, 0.88)), 1.0, s, egui::StrokeKind::Middle);
        }
        "insertion_follows" => {
            // The insertion cursor, a lead, and the playhead arrow it follows.
            line(painter, vec![p(r, 0.22, 0.14), p(r, 0.22, 0.86)], s);
            for y in [0.14, 0.86] {
                line(painter, vec![p(r, 0.12, y), p(r, 0.32, y)], s);
            }
            line(painter, vec![p(r, 0.38, 0.5), p(r, 0.56, 0.5)], s);
            head(painter, r, (0.92, 0.5), 0.36, 0.26, c);
        }
        "folder" => {
            // A folder: a tab on its top left over a wider body.
            painter.add(Shape::convex_polygon(vec![p(r, 0.1, 0.36), p(r, 0.1, 0.2), p(r, 0.42, 0.2), p(r, 0.52, 0.36)], c, Stroke::NONE));
            painter.rect_filled(Rect::from_min_max(p(r, 0.1, 0.32), p(r, 0.9, 0.82)), 1.0, c);
        }
        "triangle_left" => {
            painter.add(Shape::convex_polygon(vec![p(r, 0.24, 0.5), p(r, 0.72, 0.16), p(r, 0.72, 0.84)], c, Stroke::NONE));
        }
        "triangle_right" => {
            painter.add(Shape::convex_polygon(vec![p(r, 0.76, 0.5), p(r, 0.28, 0.16), p(r, 0.28, 0.84)], c, Stroke::NONE));
        }
        _ => {
            painter.rect_stroke(r.shrink(r.width() * 0.25), 1.0, s, egui::StrokeKind::Middle);
        }
    }
}

/// Wide glyphs drawn in the centre band of the Edit toolbar's vertical zoom rockers.
#[derive(Clone, Copy)]
pub(crate) enum ZoomGlyph {
    Audio,
    Midi,
}

/// Draw a wide vertical-zoom rocker glyph filling the rectangular rect `r`.
pub(crate) fn draw_zoom_glyph(painter: &Painter, r: Rect, glyph: ZoomGlyph, c: Color32) {
    match glyph {
        ZoomGlyph::Audio => {
            painter.line_segment([p(r, 0.04, 0.5), p(r, 0.96, 0.5)], Stroke::new(1.0, c));
            let bar = Stroke::new((r.width() / 18.0).clamp(1.1, 1.8), c);
            for (i, h) in [0.06f32, 0.14, 0.48, 0.34, 0.42, 0.24, 0.30, 0.18, 0.22, 0.14, 0.10, 0.07, 0.04].into_iter().enumerate() {
                let x = 0.08 + i as f32 * 0.07;
                painter.line_segment([p(r, x, 0.5 - h), p(r, x, 0.5 + h)], bar);
            }
        }
        ZoomGlyph::Midi => {
            let bar = Stroke::new((r.height() / 10.5).clamp(1.0, 1.5), c);
            for (x0, y0, x1, y1) in [(0.50, 0.06, 0.94, 0.34), (0.06, 0.36, 0.52, 0.64), (0.34, 0.66, 0.84, 0.94)] {
                painter.rect_stroke(Rect::from_min_max(p(r, x0, y0), p(r, x1, y1)), 0.5, bar, egui::StrokeKind::Inside);
            }
        }
    }
}
