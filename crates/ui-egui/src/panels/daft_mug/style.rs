//! Daft Mug's look, by its author: glass and neon over the night of its picture, black rubber pads, and studio hardware (brushed
//! metal, screws, knurled knobs, amber displays) for the level and the chosen pad. The same in every theme.

use crate::theme::{bold, regular};
use crate::widgets::{rounded_vgradient, show_focus};
use egui::{Align2, Color32, CornerRadius, FontId, Painter, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

pub(super) const INK: Color32 = Color32::from_rgb(0xf4, 0xf2, 0xff);
pub(super) const DIM: Color32 = Color32::from_rgb(0xa6, 0x9f, 0xc8);
pub(super) const CYAN: Color32 = Color32::from_rgb(0x22, 0xe4, 0xf4);
pub(super) const VIOLET: Color32 = Color32::from_rgb(0xc0, 0x40, 0xff);
pub(super) const PINK: Color32 = Color32::from_rgb(0xff, 0x3f, 0xc8);
pub(super) const LCD: Color32 = Color32::from_rgb(0xff, 0xb2, 0x3d);
pub(super) const GREEN: Color32 = Color32::from_rgb(0x59, 0xe0, 0x8a);
pub(super) const RED: Color32 = Color32::from_rgb(0xff, 0x5c, 0x7a);
/// The white of what is engraved in the metal.
pub(super) const ENGRAVED: Color32 = Color32::from_rgb(0xd9, 0xd9, 0xde);
const TOP: Color32 = Color32::from_rgb(0x07, 0x06, 0x15);
const BOTTOM: Color32 = Color32::from_rgb(0x16, 0x0a, 0x2e);

const BACKGROUND: &[u8] = include_bytes!("../../../../../assets/daft_mug/background.jpg");
const LOGO: &[u8] = include_bytes!("../../../../../assets/daft_mug/logo.png");

/// A font as tall as the ones the window was drawn with.
pub(super) fn font(height: f32) -> FontId {
    regular(height * 0.9)
}

pub(super) fn strong(height: f32) -> FontId {
    bold(height * 0.9)
}

/// The digits of the displays.
fn digits(height: f32) -> FontId {
    crate::theme::mono(height * 0.9)
}

pub(super) fn white(alpha: f32) -> Color32 {
    Color32::from_white_alpha((alpha * 255.0) as u8)
}

pub(super) fn black(alpha: f32) -> Color32 {
    Color32::from_black_alpha((alpha * 255.0) as u8)
}

/// A colour kept as `0xRRGGBB`.
pub(super) fn tinted(c: u32) -> Color32 {
    let part = |shift: u32| ((c >> shift) & 0xff) as u8;
    Color32::from_rgb(part(16), part(8), part(0))
}

/// The controls and the menus in the window's colours, whatever the theme.
pub(super) fn dress(ui: &mut Ui) {
    let v = ui.visuals_mut();
    v.override_text_color = Some(INK);
    v.extreme_bg_color = black(0.55);
    v.selection.bg_fill = VIOLET.gamma_multiply(0.6);
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.window_fill = Color32::from_rgb(0x1a, 0x0e, 0x36);
    v.panel_fill = v.window_fill;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, INK);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, white(0.12));
    for (w, fill) in [
        (&mut v.widgets.inactive, Color32::from_rgb(0x2b, 0x20, 0x4a)),
        (&mut v.widgets.hovered, Color32::from_rgb(0x3f, 0x30, 0x68)),
        (&mut v.widgets.active, Color32::from_rgb(0x5a, 0x30, 0x8a)),
        (&mut v.widgets.open, Color32::from_rgb(0x3f, 0x30, 0x68)),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0, white(0.15));
        w.fg_stroke = Stroke::new(1.0, INK);
        w.corner_radius = CornerRadius::same(6);
    }
}

/// A texture made once and kept while the app runs.
fn kept(ui: &Ui, name: &'static str, options: egui::TextureOptions, make: impl FnOnce() -> Option<egui::ColorImage>) -> Option<egui::TextureHandle> {
    let id = egui::Id::unique(name);
    if let Some(t) = ui.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(t);
    }
    let t = ui.ctx().load_texture(name, make()?, options);
    ui.data_mut(|d| d.insert_temp(id, t.clone()));
    Some(t)
}

fn picture(ui: &Ui, name: &'static str, bytes: &[u8]) -> Option<egui::TextureHandle> {
    kept(ui, name, egui::TextureOptions::LINEAR, || {
        let img = image::load_from_memory(bytes).ok()?.to_rgba8();
        Some(egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
    })
}

/// A run of numbers from 0 to 1, the same every time.
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / 16_777_216.0
    }
}

/// A grain laid over a surface, in tiles.
fn grain(ui: &Ui, p: &Painter, r: Rect, radius: f32, metal: bool) {
    const SIZE: usize = 192;
    let options = egui::TextureOptions { wrap_mode: egui::TextureWrapMode::Repeat, ..egui::TextureOptions::LINEAR };
    let made = kept(ui, if metal { "daft_mug_metal" } else { "daft_mug_rubber" }, options, || {
        let mut noise = Noise(if metal { 777 } else { 20_260 });
        let mut img = egui::ColorImage::filled([SIZE, SIZE], Color32::TRANSPARENT);
        for row in img.pixels.chunks_mut(SIZE) {
            // A whole brushed line is a little lighter or darker.
            let streak = noise.next();
            for px in row {
                let (n, m) = (noise.next(), noise.next());
                *px = if metal {
                    let a = 0.015 + 0.05 * streak * n;
                    if streak > 0.5 { white(a) } else { black(a) }
                } else if n < 0.46 {
                    black(0.10 + 0.40 * m)
                } else if n < 0.90 {
                    white(0.015 + 0.055 * m)
                } else if n < 0.985 {
                    white(0.07 + 0.10 * m)
                } else {
                    Color32::TRANSPARENT
                };
            }
        }
        Some(img)
    });
    if let Some(t) = made {
        let uv = Rect::from_min_size(pos2(0.0, 0.0), r.size() / SIZE as f32);
        p.add(egui::epaint::RectShape::filled(r, radius, Color32::WHITE).with_texture(t.id(), uv));
    }
}

/// The picture over the whole window, cut where it doesn't fit, darker under the header.
pub(super) fn background(ui: &Ui, r: Rect) {
    let p = ui.painter();
    p.rect_filled(r, 0.0, TOP);
    if let Some(t) = picture(ui, "daft_mug_background", BACKGROUND) {
        let size = t.size_vec2();
        let shape = size.x / size.y;
        let uv = Rect::from_center_size(pos2(0.5, 0.5), vec2((r.aspect_ratio() / shape).min(1.0), (shape / r.aspect_ratio()).min(1.0)));
        p.image(t.id(), r, uv, Color32::WHITE);
    }
    p.rect_filled(r, 0.0, TOP.gamma_multiply(0.18));
    crate::widgets::vgradient(p, r.with_max_y(r.top() + 142.0), TOP.gamma_multiply(0.55), Color32::TRANSPARENT);
}

/// The page that takes the place of the pads.
pub(super) fn page(ui: &Ui, r: Rect) {
    let p = ui.painter();
    crate::widgets::vgradient(p, r, TOP, BOTTOM);
    // A violet light from the upper left.
    let mut mesh = egui::Mesh::default();
    let centre = pos2(r.left() + r.width() * 0.2, r.top());
    mesh.colored_vertex(centre, VIOLET.gamma_multiply(0.20));
    let reach = vec2(r.width() * 0.45, r.height() * 0.8);
    for i in 0..=24_u32 {
        let a = std::f32::consts::PI * i as f32 / 24.0;
        mesh.colored_vertex(centre + vec2(-a.cos() * reach.x, a.sin() * reach.y), Color32::TRANSPARENT);
        if i > 0 {
            mesh.add_triangle(0, i, i + 1);
        }
    }
    p.with_clip_rect(r.intersect(p.clip_rect())).add(mesh);
}

/// The logo, as large as fits `r`; where it is.
pub(super) fn logo(ui: &Ui, r: Rect) -> Rect {
    let Some(t) = picture(ui, "daft_mug_logo", LOGO) else { return r };
    let size = t.size_vec2();
    let at = Rect::from_min_size(r.min, size * (r.height() / size.y).min(r.width() / size.x));
    ui.painter().image(t.id(), at, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    at
}

/// Frosted glass with a thin neon rim, tinted by `strength`.
pub(super) fn glass(p: &Painter, r: Rect, radius: f32, tint: Color32, strength: f32, light: f32) {
    rounded_vgradient(p, r, radius, white((0.10 * light).min(1.0)), white((0.035 * light).min(1.0)));
    if strength > 0.0 {
        rounded_vgradient(p, r, radius, tint.gamma_multiply(0.42 * strength), tint.gamma_multiply(0.10 * strength));
    }
    let shine = Rect::from_min_size(r.min + vec2(radius * 0.45, 1.5), vec2(r.width() - radius * 0.9, r.height() * 0.32));
    if shine.is_positive() {
        rounded_vgradient(p, shine, radius * 0.6, white((0.16 * light).min(1.0)), Color32::TRANSPARENT);
    }
    let rim = CYAN.lerp_to_gamma(PINK, 0.35).gamma_multiply((0.36 * light).min(1.0));
    p.rect_stroke(r, radius, Stroke::new(1.0, rim), StrokeKind::Inside);
}

pub(super) fn screw(p: &Painter, c: egui::Pos2, r: f32) {
    p.circle_filled(c + vec2(0.0, 1.0), r, black(0.55));
    p.circle(c, r, Color32::from_rgb(0x5c, 0x5d, 0x63), Stroke::new(0.8, black(0.8)));
    p.circle_filled(c - vec2(r * 0.3, r * 0.35), r * 0.45, white(0.22));
    // Each screw has its slot at another angle.
    let a = 0.6 + c.x * 0.37 + c.y * 0.21;
    let d = vec2(a.cos(), a.sin()) * r * 0.72;
    p.line_segment([c - d, c + d], Stroke::new(1.3, black(0.85)));
}

/// Brushed dark metal, held by four screws of radius `screws` when that isn't 0.
pub(super) fn metal(ui: &Ui, r: Rect, radius: f32, screws: f32) {
    let p = ui.painter();
    p.rect_filled(r.translate(vec2(0.0, 2.5)), radius, black(0.45));
    rounded_vgradient(p, r, radius, Color32::from_rgb(0x35, 0x36, 0x3c), Color32::from_rgb(0x17, 0x18, 0x1b));
    grain(ui, p, r, radius, true);
    let edge = r.shrink(1.0);
    p.line_segment([edge.left_top() + vec2(radius, 0.0), edge.right_top() - vec2(radius, 0.0)], Stroke::new(1.5, white(0.24)));
    p.rect_stroke(r, radius, Stroke::new(1.2, black(0.9)), StrokeKind::Outside);
    if screws > 0.0 {
        let inside = r.shrink(screws * 2.2);
        for c in [inside.left_top(), inside.right_top(), inside.left_bottom(), inside.right_bottom()] {
            screw(p, c, screws);
        }
    }
}

/// A display sunk into the metal.
pub(super) fn lcd(p: &Painter, r: Rect) {
    p.rect_filled(r.expand(1.0).translate(vec2(0.0, 1.0)), 4.0, white(0.10));
    p.rect_filled(r, 3.0, Color32::from_rgb(0x08, 0x09, 0x0a));
}

pub(super) fn engraved(p: &Painter, at: egui::Pos2, align: Align2, text: &str, height: f32) {
    p.text(at + vec2(0.0, 1.0), align, text, strong(height), black(0.7));
    p.text(at, align, text, strong(height), ENGRAVED.gamma_multiply(0.85));
}

/// One pad's rubber: black and grained, lit from above, and from beneath by what plays.
pub(super) fn rubber(ui: &Ui, r: Rect, light: Color32, glow: f32) {
    const RADIUS: f32 = 11.0;
    let p = ui.painter();
    p.rect_filled(r.translate(vec2(0.0, 3.0)).expand(1.0), RADIUS + 1.0, black(0.45));
    p.rect_filled(r.translate(vec2(0.0, 1.5)), RADIUS, black(0.35));
    rounded_vgradient(p, r, RADIUS, Color32::from_rgb(0x2c, 0x2c, 0x31), Color32::from_rgb(0x12, 0x12, 0x15));
    if glow > 0.0 {
        rounded_vgradient(p, r, RADIUS, light.gamma_multiply(0.45 * glow), light.gamma_multiply(0.62 * glow));
    }
    grain(ui, p, r, RADIUS, false);
    rounded_vgradient(p, r, RADIUS, white(0.07), black(0.22));
    let edge = r.shrink(1.0);
    p.line_segment([edge.left_top() + vec2(RADIUS, 0.0), edge.right_top() - vec2(RADIUS, 0.0)], Stroke::new(1.5, white(0.20)));
    p.line_segment([edge.left_bottom() + vec2(RADIUS, 0.0), edge.right_bottom() - vec2(RADIUS, 0.0)], Stroke::new(1.5, black(0.5)));
    p.rect_stroke(r, RADIUS, Stroke::new(1.2, black(0.85)), StrokeKind::Outside);
    if glow > 0.0 {
        p.rect_stroke(r, RADIUS, Stroke::new(2.0, light.gamma_multiply((1.2 * glow).min(1.0))), StrokeKind::Inside);
    }
}

/// The light of a hit: another, brighter colour than the pad's own.
pub(super) fn hit_light(tint: Color32) -> Color32 {
    let mut c = egui::ecolor::Hsva::from(tint);
    c.h = (c.h + 0.38).fract();
    c.s = c.s.max(0.55);
    c.v = 1.0;
    c.into()
}

/// Text in `r`, cut with an ellipsis after `rows` lines.
pub(super) fn fit(p: &Painter, r: Rect, align: egui::Align, text: &str, font: FontId, colour: Color32, rows: usize) {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, colour, r.width());
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = rows == 1;
    job.halign = align;
    let laid = p.layout_job(job);
    let x = match align {
        egui::Align::Min => r.left(),
        egui::Align::Center => r.center().x,
        egui::Align::Max => r.right(),
    };
    p.galley(pos2(x, r.center().y - laid.size().y / 2.0), laid, colour);
}

/// What a control is made of.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Look {
    Glass,
    Metal,
}

fn key_face(p: &Painter, r: Rect, resp: &Response, lit: bool) {
    let down = resp.is_pointer_button_down_on();
    p.rect_filled(r.translate(vec2(0.0, if down { 0.5 } else { 1.5 })), 5.0, black(0.5));
    let dark = Color32::from_rgb(0x1b, 0x1c, 0x20);
    let top = match (down, resp.hovered()) {
        (true, _) => dark,
        (_, true) => Color32::from_rgb(0x4a, 0x4b, 0x52),
        _ => Color32::from_rgb(0x3d, 0x3e, 0x44),
    };
    rounded_vgradient(p, r, 5.0, top, dark);
    if lit {
        p.rect_filled(r, 5.0, CYAN.gamma_multiply(0.30));
    }
    p.line_segment([r.left_top() + vec2(5.0, 1.0), r.right_top() + vec2(-5.0, 1.0)], Stroke::new(1.3, white(if down { 0.05 } else { 0.22 })));
    p.rect_stroke(r, 5.0, Stroke::new(1.1, black(0.9)), StrokeKind::Outside);
}

/// A button, or a switch that `on` tells the state of. Dimmed and deaf when it isn't `enabled`.
pub(super) fn button(ui: &Ui, r: Rect, text: &str, look: Look, on: Option<bool>, enabled: bool) -> Response {
    let resp = ui.interact(r, ui.scope_id().with(("daft_button", text)), if enabled { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| match on {
        Some(on) => egui::WidgetInfo::selected(egui::Role::Button, enabled, on, text),
        None => egui::WidgetInfo::labeled(egui::Role::Button, enabled, text),
    });
    let p = &ui.painter().with_clip_rect(ui.clip_rect());
    let lit = on == Some(true);
    match look {
        Look::Metal => {
            key_face(p, r, &resp, false);
            if on.is_some() {
                let led = pos2(r.left() + 13.0, r.center().y);
                if lit {
                    p.circle_filled(led, 7.0, GREEN.gamma_multiply(0.35));
                }
                p.circle(led, 4.0, if lit { GREEN } else { Color32::from_rgb(0x1c, 0x2a, 0x20) }, Stroke::new(1.0, black(0.8)));
            }
        }
        Look::Glass => {
            let light = if resp.is_pointer_button_down_on() {
                1.5
            } else if resp.hovered() && enabled {
                1.3
            } else {
                1.0
            };
            glass(p, r, 10.0, VIOLET, if lit { 1.0 } else { 0.0 }, light);
        }
    }
    let ink = if enabled { INK } else { INK.gamma_multiply(0.4) };
    let inside = if look == Look::Metal && on.is_some() { r.with_min_x(r.left() + 18.0) } else { r };
    fit(p, inside.shrink2(vec2(4.0, 0.0)), egui::Align::Center, text, strong(13.0), ink, 1);
    show_focus(p, r, &resp);
    resp
}

/// A list in a box: shows the chosen one of `all`, and gives the one picked.
pub(super) fn combo(ui: &Ui, r: Rect, name: &str, look: Look, now: Option<usize>, all: &[String]) -> Option<usize> {
    let shown = now.and_then(|i| all.get(i)).map_or("", String::as_str);
    menu(ui, r, name, shown, look, |ui| {
        let mut picked = None;
        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            for (i, text) in all.iter().enumerate() {
                if ui.selectable_label(Some(i) == now, text).clicked() {
                    picked = Some(i);
                }
            }
        });
        picked
    })
}

/// A box that opens a menu.
pub(super) fn menu<T>(ui: &Ui, r: Rect, name: &str, shown: &str, look: Look, add: impl FnOnce(&mut Ui) -> Option<T>) -> Option<T> {
    let resp = ui.interact(r, ui.scope_id().with(("daft_list", name)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, format!("{name}: {shown}")));
    let p = ui.painter();
    let ink = match look {
        Look::Metal => {
            lcd(p, r);
            LCD
        }
        Look::Glass => {
            glass(p, r, 9.0, INK, 0.0, if resp.hovered() { 1.3 } else { 1.0 });
            INK
        }
    };
    let text = if look == Look::Metal { digits(13.0) } else { font(13.0) };
    fit(p, Rect::from_min_max(r.min + vec2(8.0, 0.0), r.max - vec2(24.0, 0.0)), egui::Align::Min, shown, text, ink, 1);
    let c = pos2(r.right() - 14.0, r.center().y);
    let arrow = vec![c + vec2(-4.0, -2.0), c + vec2(4.0, -2.0), c + vec2(0.0, 3.0)];
    p.add(egui::Shape::convex_polygon(arrow, if look == Look::Metal { LCD } else { DIM }, Stroke::NONE));
    show_focus(p, r, &resp);
    egui::Popup::menu(&resp).show(add).and_then(|i| i.inner)
}

/// A value in a box, which a click turns into a field to type in. Gives what was typed.
pub(super) fn value_box(ui: &mut Ui, r: Rect, key: egui::Id, (name, shown): (&str, &str), look: Look, enabled: bool) -> Option<String> {
    let p = ui.painter();
    if look == Look::Metal {
        lcd(p, r);
    } else {
        p.rect(r, 4.0, white(0.07), Stroke::new(1.0, white(0.12)), StrokeKind::Inside);
    }
    let (ink, type_) = if look == Look::Metal { (LCD, digits(12.5)) } else { (INK, font(13.0)) };
    let typing = ui.data(|d| d.get_temp::<(String, bool)>(key));
    let Some((mut text, fresh)) = typing.filter(|_| enabled) else {
        fit(p, r.shrink2(vec2(3.0, 0.0)), egui::Align::Center, shown, type_, ink.gamma_multiply(if enabled { 1.0 } else { 0.4 }), 1);
        let resp = ui.interact(r, key, if enabled { Sense::click() } else { Sense::hover() });
        let said = format!("{name}, {shown}");
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &said));
        show_focus(ui.painter(), r, &resp);
        if resp.clicked() {
            ui.data_mut(|d| d.insert_temp(key, (shown.to_owned(), true)));
        }
        return None;
    };
    let field = egui::TextEdit::singleline(&mut text)
        .id(key.with("field"))
        .font(type_)
        .text_color(ink)
        .align(egui::Align2([egui::Align::Center, egui::Align::Center]))
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::symmetric(2, 1));
    let resp = crate::widgets::named_text_field(ui.put(r.shrink(1.0), field), name);
    if fresh {
        resp.request_focus();
        let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(text.chars().count()));
        if let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), resp.id) {
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), resp.id);
        }
    } else if resp.lost_focus() || !resp.has_focus() {
        ui.data_mut(|d| d.remove::<(String, bool)>(key));
        return (!ui.input(|i| i.key_pressed(egui::Key::Escape))).then_some(text);
    }
    ui.data_mut(|d| d.insert_temp(key, (text, false)));
    None
}

/// A knob with a coloured cap in a knurled skirt, and the ticks up to its place lit.
pub(super) fn knob(p: &Painter, r: Rect, at: f32, cap: Color32) {
    use std::f32::consts::PI;
    let (from, to) = (PI * 1.25, PI * 2.75);
    let way = |a: f32| vec2(a.sin(), -a.cos());
    let c = r.center();
    let outer = r.width().min(r.height()) * 0.5 - 1.0;
    let k = outer * 0.76;
    let bright = cap.lerp_to_gamma(Color32::WHITE, 0.3);
    for i in 0..=10 {
        let t = i as f32 / 10.0;
        let d = way(egui::lerp(from..=to, t));
        let colour = if t <= at + 0.001 { bright } else { white(0.28) };
        p.line_segment([c + d * (k + 3.5), c + d * outer], Stroke::new(if i % 5 == 0 { 2.0 } else { 1.2 }, colour));
    }
    p.circle_filled(c + vec2(0.0, 2.5), k, black(0.55));
    let round = |k: f32| Rect::from_center_size(c, egui::Vec2::splat(k * 2.0));
    rounded_vgradient(p, round(k), k, Color32::from_rgb(0x55, 0x56, 0x5d), Color32::from_rgb(0x13, 0x14, 0x17));
    for i in 0..40 {
        let d = way(PI * i as f32 / 20.0);
        p.line_segment([c + d * k * 0.9, c + d * k], Stroke::new(1.0, black(0.5)));
    }
    p.circle_stroke(c, k, Stroke::new(1.0, black(0.9)));
    let cr = k * 0.68;
    rounded_vgradient(p, round(cr), cr, cap.lerp_to_gamma(Color32::WHITE, 0.22), cap.lerp_to_gamma(Color32::BLACK, 0.45));
    p.circle_stroke(c, cr, Stroke::new(1.0, black(0.7)));
    p.circle_stroke(c, cr - 1.0, Stroke::new(1.0, white(0.20)));
    let d = way(egui::lerp(from..=to, at));
    p.line_segment([c + d * cr * 0.18, c + d * k * 0.96], Stroke::new(2.6, white(0.95)));
}

/// A glass track, filled from violet to cyan up to the handle at `at`.
pub(super) fn slider(p: &Painter, r: Rect, at: f32, enabled: bool) {
    let track = Rect::from_center_size(r.center(), vec2(r.width(), 6.0));
    p.rect_filled(track, 3.0, white(0.10));
    let x = egui::lerp(r.x_range(), at.clamp(0.0, 1.0));
    let fade = if enabled { 1.0 } else { 0.4 };
    let mut mesh = egui::Mesh::default();
    let (a, b) = (VIOLET.gamma_multiply(fade), CYAN.gamma_multiply(fade));
    for (px, py, colour) in [(track.left(), track.top(), a), (x, track.top(), b), (x, track.bottom(), b), (track.left(), track.bottom(), a)] {
        mesh.colored_vertex(pos2(px, py), colour);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    p.add(mesh);
    let c = pos2(x, r.center().y);
    p.circle_filled(c + vec2(0.0, 1.5), 8.0, black(0.35));
    p.circle(c, 8.0, white(0.95 * fade), Stroke::new(1.5, VIOLET.gamma_multiply(0.8 * fade)));
}

/// A card of glass with its heading; the room inside.
pub(super) fn card(p: &Painter, r: Rect, title: &str) -> Rect {
    glass(p, r, 18.0, INK, 0.0, 0.7);
    p.text(r.min + vec2(20.0, 24.0), Align2::LEFT_CENTER, title, strong(12.0), DIM);
    Rect::from_min_max(r.min + vec2(20.0, 50.0), r.max - vec2(20.0, 20.0))
}
