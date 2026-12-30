//! What the app opens with: the logo drawn star by star over its dark background, then its name, in about three seconds. A
//! click or a key goes on at once, and Preferences › Display turns it off.

use crate::SoundApp;
use crate::dashboard::picture;
use egui::epaint::Mesh;
use egui::{Color32, Painter, Pos2, Rect, Sense, Shape, Stroke, TextureId, pos2, vec2};

const BACK: &[u8] = include_bytes!("../../../assets/intro/fond.jpg");
const EMBLEM: &[u8] = include_bytes!("../../../assets/intro/embleme.png");
const ORION: &[u8] = include_bytes!("../../../assets/intro/orion.png");
const STUDIO: &[u8] = include_bytes!("../../../assets/intro/studio.png");

/// When it starts to give way to the app, and when it is over, in seconds.
const LEAVES: f32 = 2.8;
const ENDS: f32 = 3.2;
/// The most one frame moves it on: what loads as the app starts doesn't make it jump.
const STEP: f32 = 0.05;

/// The emblem's side in its picture, which the places below are counted in.
const SIDE: f32 = 608.0;
/// Where the ring is, and how far out.
const RING: (Pos2, [f32; 2]) = (pos2(303.0, 297.0), [283.0, 226.0]);
/// The stars, and how large they shine.
const STARS: [(Pos2, f32); 11] = [
    (pos2(135.0, 137.0), 1.5),
    (pos2(175.0, 275.0), 1.2),
    (pos2(268.0, 333.0), 1.0),
    (pos2(306.0, 280.0), 0.9),
    (pos2(361.0, 285.0), 1.0),
    (pos2(433.0, 172.0), 1.4),
    (pos2(488.0, 250.0), 0.8),
    (pos2(405.0, 373.0), 1.0),
    (pos2(395.0, 412.0), 1.0),
    (pos2(488.0, 411.0), 0.9),
    (pos2(428.0, 496.0), 1.2),
];
/// The lines between them, in the order they are drawn.
const LINES: [(usize, usize); 11] = [(0, 1), (1, 2), (2, 3), (3, 4), (4, 5), (5, 6), (4, 7), (2, 8), (7, 8), (7, 9), (8, 10)];

const LIGHT: Color32 = Color32::from_rgb(170, 215, 255);
const GLOW: Color32 = Color32::from_rgb(20, 110, 235);

/// How far into it the app is.
#[derive(Default)]
pub(crate) struct Intro {
    at: f32,
}

/// 0 before `from`, 1 after `to`, and gently between.
fn ease(at: f32, from: f32, to: f32) -> f32 {
    let x = ((at - from) / (to - from)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Starts it, when the preferences have it.
pub(crate) fn start(app: &mut SoundApp) {
    if app.engine.prefs.on("opening_animation") && app.ui.reduce_visual_effects != crate::preferences::ReduceVisualEffects::Always {
        app.intro = Some(Intro::default());
    }
}

/// A key or a click while it runs ends it and does nothing else. Before anything reads the input.
pub(crate) fn take_input(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(intro) = app.intro.as_mut() else { return };
    let pressed = ctx.input_mut(|i| {
        let press = |e: &egui::Event| matches!(e, egui::Event::Key { pressed: true, .. } | egui::Event::PointerButton { pressed: true, .. });
        let pressed = i.events.iter().any(press);
        i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)));
        pressed
    });
    if pressed {
        intro.at = intro.at.max(LEAVES);
    }
}

/// Draws it over everything, and moves it on.
pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(intro) = app.intro.as_mut() else { return };
    let at = intro.at;
    intro.at += ctx.input(|i| i.stable_dt).clamp(0.0, STEP);
    if at >= ENDS {
        app.intro = None;
        return;
    }
    ctx.request_repaint();
    let screen = ctx.content_rect();
    let id = egui::Id::unique("opening_animation");
    egui::Area::new(id).order(egui::Order::Tooltip).fixed_pos(screen.min).constrain(false).show(ctx, |ui| {
        let resp = ui.allocate_rect(screen, Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Orion-Studio"));
    });
    // Not with the area's own painter: an area stays unseen in its first frame, which would show the app behind it.
    draw(&ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, id)), screen, at);
}

fn draw(p: &Painter, screen: Rect, at: f32) {
    let gone = 1.0 - ease(at, LEAVES, ENDS);
    p.rect_filled(screen, 0.0, Color32::BLACK.gamma_multiply(gone));
    // The emblem and the name together stand in the middle, the emblem on the middle of the circles behind it.
    let side = (screen.height() * 0.42).min(screen.width() * 0.4);
    let middle = screen.center() - vec2(0.0, side * 0.17);
    background(p, screen, middle, at, gone);
    let emblem = Rect::from_center_size(middle, vec2(side, side * 596.0 / SIDE));
    let drawn = ease(at, 1.05, 1.65);
    trace(p, emblem, at, (1.0 - ease(at, 1.35, 1.8)) * gone);
    if let Some(texture) = picture(p, "intro emblem", EMBLEM, side) {
        p.image(texture, emblem, WHOLE, Color32::WHITE.gamma_multiply(drawn * gone));
    }
    let name = Rect::from_center_size(pos2(middle.x, emblem.bottom() + side * 0.17), vec2(side * 1.26, side * 1.26 * 122.0 / 765.0));
    if let Some(texture) = picture(p, "intro name", ORION, name.width()) {
        let edge = ease(at, 1.4, 2.0) * 1.4 - 0.2;
        band(p, texture, name, |x| Color32::WHITE.gamma_multiply(((edge - x) / 0.2).clamp(0.0, 1.0) * gone));
        // A light passes over it once: added to what is there.
        let light = ease(at, 1.95, 2.6) * 1.6 - 0.3;
        band(p, texture, name, |x| {
            let [r, g, b, _] = Color32::from_rgb(190, 215, 255).gamma_multiply((-((x - light) / 0.09).powi(2)).exp() * 0.8 * gone).to_array();
            Color32::from_rgba_premultiplied(r, g, b, 0)
        });
    }
    let studio = Rect::from_center_size(pos2(middle.x, name.bottom() + side * 0.075), vec2(side * 0.81, side * 0.81 * 67.0 / 495.0));
    if let Some(texture) = picture(p, "intro studio", STUDIO, studio.width()) {
        p.image(texture, studio, WHOLE, Color32::WHITE.gamma_multiply(ease(at, 1.75, 2.2) * gone));
    }
}

const WHOLE: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1.0, 1.0) };

/// The circles, their middle at `middle`, coming very slowly to rest.
fn background(p: &Painter, screen: Rect, middle: Pos2, at: f32, gone: f32) {
    // The middle of the circles in the picture.
    const HEART: egui::Vec2 = vec2(0.499, 0.512);
    let Some(texture) = picture(p, "intro back", BACK, screen.width()) else { return };
    let aspect = 1097.0 / 1920.0;
    let away = middle - screen.min;
    let left = screen.size() - away;
    // Wide enough to reach every edge from there.
    let across = (away.x / HEART.x).max(left.x / (1.0 - HEART.x));
    let down = (away.y / HEART.y).max(left.y / (1.0 - HEART.y)) / aspect;
    let width = across.max(down) * (1.06 - 0.06 * ease(at, 0.0, LEAVES));
    let size = vec2(width, width * aspect);
    p.image(texture, Rect::from_min_size(middle - size * HEART, size), WHOLE, Color32::WHITE.gamma_multiply(ease(at, 0.0, 0.6) * gone));
}

/// The ring and the constellation in light, before the emblem takes their place.
fn trace(p: &Painter, emblem: Rect, at: f32, shine: f32) {
    if shine <= 0.0 {
        return;
    }
    let k = emblem.width() / SIDE;
    let place = |at: Pos2| emblem.min + at.to_vec2() * k;
    let glowing = |points: &[Pos2], strength: f32| {
        for (width, color, part) in [(9.0, GLOW, 0.16), (4.5, GLOW, 0.35), (1.6, LIGHT, 0.95)] {
            p.add(Shape::line(points.to_vec(), Stroke::new((width * k).max(0.8), color.gamma_multiply(part * strength * shine))));
        }
    };
    let round = ease(at, 0.2, 1.15);
    if round > 0.0 {
        for (radius, turn) in RING.1.iter().zip([1.0, -1.0]) {
            const PARTS: u16 = 120;
            let points: Vec<Pos2> = (0..=PARTS)
                .map(|i| {
                    let angle = std::f32::consts::FRAC_PI_2 + turn * round * std::f32::consts::TAU * f32::from(i) / f32::from(PARTS);
                    place(RING.0 + vec2(angle.cos(), angle.sin()) * *radius)
                })
                .collect();
            glowing(&points, 0.8);
        }
    }
    // Each line leaves its star a little after the one before.
    let starts = |i: usize| 0.35 + 0.065 * i as f32;
    let mut lit = [f32::MAX; STARS.len()];
    if let Some(first) = lit.first_mut() {
        *first = starts(0) - 0.1;
    }
    for (i, (from, to)) in LINES.iter().enumerate() {
        let (Some((a, _)), Some((b, _))) = (STARS.get(*from), STARS.get(*to)) else { continue };
        let reached = ease(at, starts(i), starts(i) + 0.22);
        if let Some(star) = lit.get_mut(*to) {
            *star = star.min(starts(i) + 0.18);
        }
        if reached > 0.0 {
            glowing(&[place(*a), place(a.lerp(*b, reached))], 1.0);
        }
    }
    for ((star, size), since) in STARS.iter().zip(lit) {
        let on = ease(at, since, since + 0.2);
        // It flares as it lights up, then settles.
        let flare = 1.0 + 0.6 * on * (1.0 - ease(at, since + 0.1, since + 0.5));
        glow(p, place(*star), 34.0 * size * flare * k, GLOW.gamma_multiply(0.75 * on * shine));
        glow(p, place(*star), 13.0 * size * flare * k, Color32::WHITE.gamma_multiply(on * shine));
    }
}

/// A round light that fades out to `radius`.
fn glow(p: &Painter, at: Pos2, radius: f32, color: Color32) {
    const AROUND: u16 = 28;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(at, color);
    for i in 0..=AROUND {
        let angle = std::f32::consts::TAU * f32::from(i) / f32::from(AROUND);
        let (inner, outer) = (vec2(angle.cos(), angle.sin()) * radius * 0.4, vec2(angle.cos(), angle.sin()) * radius);
        mesh.colored_vertex(at + inner, color.gamma_multiply(0.45));
        mesh.colored_vertex(at + outer, Color32::TRANSPARENT);
        if i > 0 {
            let n = u32::from(i) * 2 + 1;
            mesh.add_triangle(0, n - 2, n);
            mesh.add_triangle(n - 2, n - 1, n);
            mesh.add_triangle(n - 1, n + 1, n);
        }
    }
    p.add(Shape::mesh(mesh));
}

/// The picture in `r`, each part of it from left (0) to right (1) in its own `color`.
fn band(p: &Painter, texture: TextureId, r: Rect, color: impl Fn(f32) -> Color32) {
    const PARTS: u16 = 48;
    let mut mesh = Mesh::with_texture(texture);
    for i in 0..=PARTS {
        let x = f32::from(i) / f32::from(PARTS);
        for y in [0.0, 1.0] {
            let pos = r.min + r.size() * vec2(x, y);
            mesh.vertices.push(egui::epaint::Vertex { pos, uv: pos2(x, y), color: color(x) });
        }
        if i > 0 {
            let n = u32::from(i) * 2;
            mesh.add_triangle(n - 2, n - 1, n);
            mesh.add_triangle(n - 1, n + 1, n);
        }
    }
    p.add(Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_runs_to_its_end_and_a_key_ends_it_sooner() {
        for key in [false, true] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            start(&mut app);
            let ctx = egui::Context::default();
            crate::framework::install_headless(&ctx);
            let mut frames = 0_u16;
            while app.intro.is_some() && frames < 400 {
                let press =
                    egui::Event::Key { key: egui::Key::Space, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320.0, 200.0))),
                    time: Some(f64::from(frames) / 30.0),
                    events: if key && frames == 10 { vec![press] } else { vec![] },
                    ..Default::default()
                };
                ctx.run_ui(input, |ui| {
                    take_input(&mut app, ui.ctx());
                    assert!(app.intro.is_none() || !ui.input(|i| i.key_pressed(egui::Key::Space) && !i.events.is_empty()));
                    show(&mut app, ui.ctx());
                })
                .textures_delta
                .clear();
                frames += 1;
            }
            assert!(if key { (15..40).contains(&frames) } else { (90..120).contains(&frames) }, "{key}: {frames}");
        }
    }

    #[test]
    fn the_preference_leaves_it_out() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.ui.reduce_visual_effects = crate::preferences::ReduceVisualEffects::Always;
        start(&mut app);
        assert!(app.intro.is_none());
    }
}
