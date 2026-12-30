//! Icons drawn procedurally with the egui painter. Original Orion-Studio artwork (MIT OR Apache-2.0);
//! no image files and nothing derived from any other product's icons.

use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};

fn p(r: Rect, x: f32, y: f32) -> Pos2 {
    pos2(r.min.x + r.width() * x, r.min.y + r.height() * y)
}

/// Draw icon `name` inside `r` with colour `c`.
pub fn draw(painter: &Painter, r: Rect, name: &str, c: Color32) {
    let s = Stroke::new((r.width() / 14.0).clamp(1.2, 2.4), c);
    match name {
        "play" => {
            painter.add(Shape::convex_polygon(vec![p(r, 0.28, 0.18), p(r, 0.82, 0.5), p(r, 0.28, 0.82)], c, Stroke::NONE));
        }
        "pin" => {
            painter.rect_filled(Rect::from_min_max(p(r, 0.3, 0.05), p(r, 0.7, 0.45)), 1.0, c);
            painter.rect_filled(Rect::from_min_max(p(r, 0.15, 0.45), p(r, 0.85, 0.6)), 0.5, c);
            painter.line_segment([p(r, 0.5, 0.6), p(r, 0.5, 1.0)], Stroke::new(1.5, c));
        }
        // Three faders of a console, their caps at different heights.
        "mixer" => {
            for (x, cap) in [(0.18, 0.62), (0.5, 0.3), (0.82, 0.5)] {
                painter.line_segment([p(r, x, 0.06), p(r, x, 0.94)], Stroke::new(1.0, c));
                painter.rect_filled(Rect::from_center_size(p(r, x, cap), vec2(r.width() * 0.26, r.height() * 0.2)), 0.5, c);
            }
        }
        // Tracks with their clips.
        "edit_window" => {
            for (y, from, to) in [(0.2, 0.06, 0.6), (0.5, 0.36, 0.94), (0.8, 0.14, 0.72)] {
                painter.line_segment([p(r, 0.02, y), p(r, 0.98, y)], Stroke::new(1.0, c.gamma_multiply(0.5)));
                painter.rect_filled(Rect::from_min_max(p(r, from, y - 0.11), p(r, to, y + 0.11)), 1.0, c);
            }
        }
        // A fader and the arrow that makes it taller.
        "tall_faders" => {
            painter.line_segment([p(r, 0.3, 0.04), p(r, 0.3, 0.96)], s);
            painter.rect_filled(Rect::from_center_size(p(r, 0.3, 0.4), vec2(r.width() * 0.4, r.height() * 0.2)), 0.5, c);
            painter.line_segment([p(r, 0.76, 0.14), p(r, 0.76, 0.86)], s);
            painter.add(Shape::line(vec![p(r, 0.6, 0.3), p(r, 0.76, 0.12), p(r, 0.92, 0.3)], s));
            painter.add(Shape::line(vec![p(r, 0.6, 0.7), p(r, 0.76, 0.88), p(r, 0.92, 0.7)], s));
        }
        "stop" => {
            painter.rect_filled(Rect::from_min_max(p(r, 0.26, 0.26), p(r, 0.74, 0.74)), 1.0, c);
        }
        "record" => {
            painter.circle_filled(r.center(), r.width() * 0.27, c);
        }
        "rtz" => {
            painter.rect_filled(Rect::from_min_max(p(r, 0.24, 0.26), p(r, 0.34, 0.74)), 0.0, c);
            painter.add(Shape::convex_polygon(vec![p(r, 0.76, 0.26), p(r, 0.76, 0.74), p(r, 0.36, 0.5)], c, Stroke::NONE));
        }
        "end" => {
            painter.rect_filled(Rect::from_min_max(p(r, 0.66, 0.26), p(r, 0.76, 0.74)), 0.0, c);
            painter.add(Shape::convex_polygon(vec![p(r, 0.24, 0.26), p(r, 0.64, 0.5), p(r, 0.24, 0.74)], c, Stroke::NONE));
        }
        "rewind" => {
            for dx in [0.0, 0.26] {
                painter.add(Shape::convex_polygon(vec![p(r, 0.5 + dx, 0.28), p(r, 0.5 + dx, 0.72), p(r, 0.22 + dx, 0.5)], c, Stroke::NONE));
            }
        }
        "ffwd" => {
            for dx in [0.0, 0.26] {
                painter.add(Shape::convex_polygon(vec![p(r, 0.24 + dx, 0.28), p(r, 0.52 + dx, 0.5), p(r, 0.24 + dx, 0.72)], c, Stroke::NONE));
            }
        }
        "loop" => {
            let rr = Rect::from_min_max(p(r, 0.2, 0.3), p(r, 0.8, 0.7));
            painter.rect_stroke(rr, rr.height() * 0.5, s, egui::StrokeKind::Middle);
            painter.add(Shape::convex_polygon(vec![p(r, 0.55, 0.2), p(r, 0.68, 0.3), p(r, 0.55, 0.4)], c, Stroke::NONE));
        }
        "zoom" => {
            painter.circle_stroke(p(r, 0.42, 0.4), r.width() * 0.2, s);
            painter.line_segment([p(r, 0.56, 0.55), p(r, 0.8, 0.8)], Stroke::new(s.width * 1.6, c));
        }
        "zoom_toggle" => {
            for (x, y, dx, dy) in [(0.18, 0.24, 0.16, 0.14), (0.82, 0.24, -0.16, 0.14), (0.18, 0.76, 0.16, -0.14), (0.82, 0.76, -0.16, -0.14)] {
                painter.add(Shape::line(vec![p(r, x + dx, y), p(r, x, y), p(r, x, y + dy)], s));
            }
            painter.rect_filled(Rect::from_min_max(p(r, 0.34, 0.41), p(r, 0.66, 0.59)), 1.0, c);
        }
        "trim" => {
            painter.line_segment([p(r, 0.5, 0.2), p(r, 0.5, 0.8)], s);
            painter.line_segment([p(r, 0.15, 0.5), p(r, 0.85, 0.5)], s);
            for (a, b, d) in [(0.15, 0.5, 1.0), (0.85, 0.5, -1.0)] {
                painter.add(Shape::convex_polygon(vec![p(r, a, b), p(r, a + 0.12 * d, b - 0.1), p(r, a + 0.12 * d, b + 0.1)], c, Stroke::NONE));
            }
        }
        "selector" => {
            painter.line_segment([p(r, 0.5, 0.2), p(r, 0.5, 0.8)], s);
            painter.line_segment([p(r, 0.4, 0.2), p(r, 0.6, 0.2)], s);
            painter.line_segment([p(r, 0.4, 0.8), p(r, 0.6, 0.8)], s);
            // Waveform hint on either side.
            for (i, h) in [0.1, 0.22, 0.14, 0.26, 0.12].iter().enumerate() {
                let x = 0.12 + i as f32 * 0.06;
                painter.line_segment([p(r, x, 0.5 - h), p(r, x, 0.5 + h)], Stroke::new(s.width * 0.7, c));
                let x2 = 0.88 - i as f32 * 0.06;
                painter.line_segment([p(r, x2, 0.5 - h), p(r, x2, 0.5 + h)], Stroke::new(s.width * 0.7, c));
            }
        }
        "grabber" => {
            // A stylised open hand: palm + four fingers + thumb.
            let palm = Rect::from_min_max(p(r, 0.3, 0.45), p(r, 0.72, 0.82));
            painter.rect_stroke(palm, 4.0, s, egui::StrokeKind::Middle);
            for (i, top) in [0.22, 0.16, 0.18, 0.26].iter().enumerate() {
                let x = 0.34 + i as f32 * 0.11;
                painter.line_segment([p(r, x, 0.47), p(r, x, *top)], s);
            }
            painter.line_segment([p(r, 0.3, 0.62), p(r, 0.18, 0.48)], s);
        }
        "scrubber" => {
            painter.add(Shape::convex_polygon(
                vec![p(r, 0.18, 0.4), p(r, 0.3, 0.4), p(r, 0.46, 0.24), p(r, 0.46, 0.76), p(r, 0.3, 0.6), p(r, 0.18, 0.6)],
                c,
                Stroke::NONE,
            ));
            for (k, rad) in [0.14f32, 0.26].iter().enumerate() {
                let n = 8;
                let pts: Vec<Pos2> = (0..=n)
                    .map(|i| {
                        let a = -0.8 + 1.6 * i as f32 / n as f32;
                        let cc = p(r, 0.46, 0.5);
                        pos2(cc.x + a.cos() * r.width() * rad, cc.y + a.sin() * r.height() * rad)
                    })
                    .collect();
                painter.add(Shape::line(pts, Stroke::new(s.width * (1.0 - k as f32 * 0.2), c)));
            }
        }
        "pencil" => {
            painter.line_segment([p(r, 0.25, 0.75), p(r, 0.72, 0.28)], Stroke::new(s.width * 2.2, c));
            painter.add(Shape::convex_polygon(vec![p(r, 0.18, 0.82), p(r, 0.22, 0.66), p(r, 0.34, 0.78)], c, Stroke::NONE));
        }
        "speaker" => {
            painter.add(Shape::convex_polygon(
                vec![p(r, 0.2, 0.4), p(r, 0.34, 0.4), p(r, 0.52, 0.22), p(r, 0.52, 0.78), p(r, 0.34, 0.6), p(r, 0.2, 0.6)],
                c,
                Stroke::NONE,
            ));
        }
        "click" => {
            painter.add(Shape::convex_polygon(vec![p(r, 0.5, 0.15), p(r, 0.78, 0.85), p(r, 0.22, 0.85)], Color32::TRANSPARENT, s));
            painter.line_segment([p(r, 0.5, 0.7), p(r, 0.7, 0.25)], s);
        }
        "link" => {
            painter.circle_stroke(p(r, 0.38, 0.5), r.width() * 0.16, s);
            painter.circle_stroke(p(r, 0.62, 0.5), r.width() * 0.16, s);
        }
        "plus" => {
            painter.line_segment([p(r, 0.5, 0.25), p(r, 0.5, 0.75)], s);
            painter.line_segment([p(r, 0.25, 0.5), p(r, 0.75, 0.5)], s);
        }
        "search" => {
            painter.circle_stroke(p(r, 0.43, 0.43), r.width() * 0.24, s);
            painter.line_segment([p(r, 0.61, 0.61), p(r, 0.84, 0.84)], Stroke::new(s.width * 1.4, c));
        }
        "minus" => {
            painter.line_segment([p(r, 0.25, 0.5), p(r, 0.75, 0.5)], s);
        }
        "triangle_down" => {
            painter.add(Shape::convex_polygon(vec![p(r, 0.25, 0.35), p(r, 0.75, 0.35), p(r, 0.5, 0.68)], c, Stroke::NONE));
        }
        "note" => {
            painter.circle_filled(p(r, 0.38, 0.72), r.width() * 0.13, c);
            painter.line_segment([p(r, 0.5, 0.72), p(r, 0.5, 0.2)], s);
            painter.line_segment([p(r, 0.5, 0.2), p(r, 0.72, 0.32)], s);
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
        "steps" => {
            for (i, on) in [true, false, false, true, false, true, true, false].into_iter().enumerate() {
                let (x, y) = (0.14 + (i % 4) as f32 * 0.19, if i < 4 { 0.28 } else { 0.54 });
                let cell = Rect::from_min_max(p(r, x, y), p(r, x + 0.14, y + 0.18));
                if on {
                    painter.rect_filled(cell, 1.0, c);
                } else {
                    painter.rect_stroke(cell, 1.0, Stroke::new(s.width * 0.7, c), egui::StrokeKind::Inside);
                }
            }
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
        "scissors" => {
            painter.line_segment([p(r, 0.28, 0.16), p(r, 0.62, 0.66)], s);
            painter.line_segment([p(r, 0.72, 0.16), p(r, 0.38, 0.66)], s);
            painter.circle_stroke(p(r, 0.32, 0.76), r.width() * 0.11, s);
            painter.circle_stroke(p(r, 0.68, 0.76), r.width() * 0.11, s);
        }
        "glue" => {
            // Two notes and the seam that holds them.
            painter.rect_filled(Rect::from_min_max(p(r, 0.1, 0.4), p(r, 0.44, 0.62)), 1.0, c);
            painter.rect_filled(Rect::from_min_max(p(r, 0.56, 0.4), p(r, 0.9, 0.62)), 1.0, c);
            painter.line_segment([p(r, 0.5, 0.18), p(r, 0.5, 0.84)], s);
        }
        "chord" => {
            for (x, y) in [(0.16, 0.7), (0.3, 0.44), (0.16, 0.18)] {
                painter.rect_filled(Rect::from_min_max(p(r, x, y), p(r, x + 0.54, y + 0.16)), 1.0, c);
            }
        }
        "detach" | "attach" => {
            let thin = Stroke::new(r.width() * 0.09, c);
            // The window it leaves or goes back to, and an arrow out of or into it.
            let sides = [(0.52, 0.2), (0.14, 0.2), (0.14, 0.88), (0.82, 0.88), (0.82, 0.5)];
            painter.add(Shape::line(sides.iter().map(|(x, y)| p(r, *x, *y)).collect(), thin));
            painter.line_segment([p(r, 0.46, 0.56), p(r, 0.9, 0.12)], thin);
            let tip = if name == "detach" { [(0.64, 0.1), (0.92, 0.1), (0.92, 0.38)] } else { [(0.44, 0.3), (0.44, 0.58), (0.72, 0.58)] };
            painter.add(Shape::line(tip.iter().map(|(x, y)| p(r, *x, *y)).collect(), thin));
        }
        "full_screen" | "full_screen_exit" => {
            let thin = Stroke::new(r.width() * 0.11, c);
            // Four corners, opened out or drawn in.
            let (corner, end) = if name == "full_screen" { (0.1, 0.36) } else { (0.38, 0.1) };
            for (fx, fy) in [(false, false), (true, false), (true, true), (false, true)] {
                let q = |x: f32, y: f32| p(r, if fx { 1.0 - x } else { x }, if fy { 1.0 - y } else { y });
                painter.add(Shape::line(vec![q(end, corner), q(corner, corner), q(corner, end)], thin));
            }
        }
        "power" => {
            let thin = Stroke::new(r.width() * 0.12, c);
            let ring = (0..=16).map(|k| {
                let a = std::f32::consts::PI * (-0.32 + 1.64 * k as f32 / 16.0);
                p(r, 0.5 + 0.34 * a.cos(), 0.55 + 0.34 * a.sin())
            });
            painter.add(Shape::line(ring.collect(), thin));
            painter.line_segment([p(r, 0.5, 0.1), p(r, 0.5, 0.5)], thin);
        }
        "magnet" => {
            let thick = Stroke::new(r.width() * 0.17, c);
            // A horseshoe, open at the bottom, its poles apart from it.
            let bow = |k: usize| {
                let a = std::f32::consts::PI * (1.0 + k as f32 / 12.0);
                p(r, 0.5 + 0.29 * a.cos(), 0.44 + 0.29 * a.sin())
            };
            let mut line = vec![p(r, 0.21, 0.64)];
            line.extend((0..=12).map(bow));
            line.push(p(r, 0.79, 0.64));
            painter.add(Shape::line(line, thick));
            for x in [0.21, 0.79] {
                painter.line_segment([p(r, x, 0.73), p(r, x, 0.88)], thick);
            }
        }
        "warp" => {
            for (x, top) in [(0.2, 0.2), (0.8, 0.2)] {
                painter.line_segment([p(r, x, top), p(r, x, 0.8)], s);
            }
            painter.line_segment([p(r, 0.3, 0.5), p(r, 0.7, 0.5)], s);
            for (a, d) in [(0.28, 1.0), (0.72, -1.0)] {
                painter.add(Shape::convex_polygon(vec![p(r, a, 0.5), p(r, a + 0.14 * d, 0.38), p(r, a + 0.14 * d, 0.62)], c, Stroke::NONE));
            }
        }
        "volume_line" => {
            painter.add(Shape::line(vec![p(r, 0.1, 0.7), p(r, 0.36, 0.3), p(r, 0.64, 0.62), p(r, 0.9, 0.24)], s));
            for (x, y) in [(0.36, 0.3), (0.64, 0.62)] {
                painter.circle_filled(p(r, x, y), r.width() * 0.09, c);
            }
        }
        "spectral_box" => {
            painter.rect_stroke(Rect::from_min_max(p(r, 0.2, 0.28), p(r, 0.8, 0.72)), 0.0, s, egui::StrokeKind::Middle);
        }
        "spectral_time" => {
            for x in [0.34, 0.66] {
                painter.line_segment([p(r, x, 0.12), p(r, x, 0.88)], s);
            }
            painter.rect_filled(Rect::from_min_max(p(r, 0.34, 0.12), p(r, 0.66, 0.88)), 0.0, c.gamma_multiply(0.35));
        }
        "spectral_band" => {
            for y in [0.36, 0.64] {
                painter.line_segment([p(r, 0.12, y), p(r, 0.88, y)], s);
            }
            painter.rect_filled(Rect::from_min_max(p(r, 0.12, 0.36), p(r, 0.88, 0.64)), 0.0, c.gamma_multiply(0.35));
        }
        "lasso" => {
            let line = [(0.42, 0.66), (0.2, 0.56), (0.16, 0.34), (0.4, 0.18), (0.7, 0.2), (0.86, 0.38), (0.74, 0.6), (0.42, 0.66), (0.34, 0.88)];
            painter.add(Shape::line(line.iter().map(|(x, y)| p(r, *x, *y)).collect(), s));
        }
        "brush" => {
            painter.line_segment([p(r, 0.84, 0.16), p(r, 0.48, 0.52)], Stroke::new(s.width * 1.6, c));
            painter.circle_filled(p(r, 0.34, 0.68), r.width() * 0.17, c);
        }
        "wand" => {
            painter.line_segment([p(r, 0.16, 0.84), p(r, 0.58, 0.42)], Stroke::new(s.width * 1.6, c));
            for (x, y) in [(0.72, 0.28), (0.44, 0.18), (0.84, 0.56)] {
                painter.line_segment([p(r, x - 0.08, y), p(r, x + 0.08, y)], s);
                painter.line_segment([p(r, x, y - 0.08), p(r, x, y + 0.08)], s);
            }
        }
        "mute" => {
            painter.rect_stroke(Rect::from_min_max(p(r, 0.12, 0.36), p(r, 0.88, 0.64)), 1.0, s, egui::StrokeKind::Inside);
            painter.line_segment([p(r, 0.24, 0.84), p(r, 0.76, 0.16)], s);
        }
        "velocity" => {
            for (x, top) in [(0.24, 0.6), (0.5, 0.36), (0.76, 0.16)] {
                painter.line_segment([p(r, x, 0.86), p(r, x, top)], Stroke::new(s.width * 1.8, c));
            }
        }
        "camera" => {
            let k = r.width() / 24.0;
            let at = |x: f32, y: f32| r.min + vec2(x, y) * k;
            let line = Stroke::new((1.8 * k).max(1.2), c);
            let outline = [(2.5, 7.0), (7.0, 7.0), (9.0, 4.0), (15.0, 4.0), (17.0, 7.0), (21.5, 7.0), (21.5, 20.0), (2.5, 20.0)];
            painter.add(Shape::closed_line(outline.iter().map(|(x, y)| at(*x, *y)).collect(), line));
            painter.circle_stroke(at(12.0, 13.0), 4.0 * k, line);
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
            let n = 24;
            let pts: Vec<Pos2> = (0..=n)
                .map(|i| {
                    let t = i as f32 / n as f32;
                    pos2(
                        r.min.x + r.width() * (0.12 + 0.76 * t),
                        r.center().y - (t * 18.0).sin() * r.height() * 0.28 * (1.0 - (t - 0.5).abs() * 1.6).max(0.1),
                    )
                })
                .collect();
            painter.add(Shape::line(pts, s));
        }
        "tab_transient" => {
            painter.line_segment([p(r, 0.08, 0.5), p(r, 0.3, 0.5)], s);
            painter.add(Shape::convex_polygon(vec![p(r, 0.42, 0.5), p(r, 0.28, 0.36), p(r, 0.28, 0.64)], c, Stroke::NONE));
            painter.line_segment([p(r, 0.5, 0.16), p(r, 0.5, 0.84)], s);
            for (x, h) in [(0.64, 0.32), (0.78, 0.2), (0.92, 0.1)] {
                painter.line_segment([p(r, x, 0.5 - h), p(r, x, 0.5 + h)], s);
            }
        }
        "link_track" => {
            // A link chain below two track rows, so the track link reads apart from the timeline link's plain chain.
            painter.line_segment([p(r, 0.12, 0.18), p(r, 0.88, 0.18)], s);
            painter.line_segment([p(r, 0.12, 0.32), p(r, 0.88, 0.32)], s);
            painter.circle_stroke(p(r, 0.38, 0.72), r.width() * 0.16, s);
            painter.circle_stroke(p(r, 0.62, 0.72), r.width() * 0.16, s);
        }
        "insertion_follows" => {
            // The insertion line, a lead, and the playhead arrow it follows.
            painter.line_segment([p(r, 0.3, 0.14), p(r, 0.3, 0.86)], s);
            painter.line_segment([p(r, 0.42, 0.5), p(r, 0.62, 0.5)], s);
            painter.add(Shape::convex_polygon(vec![p(r, 0.84, 0.5), p(r, 0.64, 0.34), p(r, 0.64, 0.66)], c, Stroke::NONE));
        }
        "folder" => {
            // A folder: a tab on its top left over a wider body.
            painter.add(Shape::convex_polygon(vec![p(r, 0.1, 0.36), p(r, 0.1, 0.2), p(r, 0.42, 0.2), p(r, 0.52, 0.36)], c, Stroke::NONE));
            painter.rect_filled(Rect::from_min_max(p(r, 0.1, 0.32), p(r, 0.9, 0.82)), 1.0, c);
        }
        _ => {
            painter.rect_stroke(r.shrink(r.width() * 0.25), 1.0, s, egui::StrokeKind::Middle);
        }
    }
}
