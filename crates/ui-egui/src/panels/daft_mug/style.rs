//! Daft Mug's look, by its author: black rubber pads and glass over neon light. The same in every theme.

use crate::theme::regular;
use egui::{Color32, CornerRadius, FontId, Painter, Rect, Stroke, StrokeKind, Ui, pos2, vec2};

pub(super) const INK: Color32 = Color32::from_rgb(0xf2, 0xee, 0xff);
pub(super) const DIM: Color32 = Color32::from_rgb(0xb4, 0xa9, 0xd6);
pub(super) const CYAN: Color32 = Color32::from_rgb(0x22, 0xe4, 0xf4);
pub(super) const VIOLET: Color32 = Color32::from_rgb(0xa2, 0x4d, 0xff);
pub(super) const AMBER: Color32 = Color32::from_rgb(0xff, 0xb0, 0x2e);
pub(super) const RED: Color32 = Color32::from_rgb(0xff, 0x3b, 0x5c);
const NIGHT: Color32 = Color32::from_rgb(0x12, 0x08, 0x26);

const BACKGROUND: &[u8] = include_bytes!("../../../../../assets/daft_mug/background.jpg");
const LOGO: &[u8] = include_bytes!("../../../../../assets/daft_mug/logo.png");

pub(super) fn font(size: f32) -> FontId {
    regular(size)
}

/// A colour kept as `0xRRGGBB`.
pub(super) fn tinted(c: u32) -> Color32 {
    let part = |shift: u32| ((c >> shift) & 0xff) as u8;
    Color32::from_rgb(part(16), part(8), part(0))
}

/// The controls in the window's colours, whatever the theme.
pub(super) fn dress(ui: &mut Ui) {
    let v = ui.visuals_mut();
    v.override_text_color = Some(INK);
    v.extreme_bg_color = Color32::from_black_alpha(140);
    v.selection.bg_fill = VIOLET.gamma_multiply(0.75);
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    let faces = [
        (&mut v.widgets.inactive, Color32::from_rgb(0x2b, 0x20, 0x4a)),
        (&mut v.widgets.hovered, Color32::from_rgb(0x3f, 0x30, 0x68)),
        (&mut v.widgets.active, VIOLET),
        (&mut v.widgets.open, Color32::from_rgb(0x3f, 0x30, 0x68)),
    ];
    for (w, fill) in faces {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0, Color32::from_white_alpha(38));
        w.fg_stroke = Stroke::new(1.0, INK);
        w.corner_radius = CornerRadius::same(5);
    }
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, INK);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_white_alpha(30));
}

fn texture(ui: &Ui, name: &'static str, bytes: &[u8]) -> Option<egui::TextureHandle> {
    let id = egui::Id::unique(name);
    if let Some(t) = ui.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(t);
    }
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let t = ui.ctx().load_texture(name, egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()), egui::TextureOptions::LINEAR);
    ui.data_mut(|d| d.insert_temp(id, t.clone()));
    Some(t)
}

pub(super) fn background(ui: &Ui, r: Rect) {
    let p = ui.painter();
    p.rect_filled(r, 10.0, NIGHT);
    if let Some(t) = texture(ui, "daft_mug_background", BACKGROUND) {
        // Fills the window: what does not fit is cut at the sides.
        let size = t.size_vec2();
        let part = (r.aspect_ratio() / (size.x / size.y)).min(1.0);
        let tall = ((size.x / size.y) / r.aspect_ratio()).min(1.0);
        let uv = Rect::from_center_size(pos2(0.5, 0.5), vec2(part, tall));
        p.add(egui::epaint::RectShape::filled(r, 10.0, Color32::from_gray(150)).with_texture(t.id(), uv));
    }
}

pub(super) fn logo(ui: &Ui, r: Rect) {
    if let Some(t) = texture(ui, "daft_mug_logo", LOGO) {
        ui.painter().image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }
}

/// A pane of dark glass with a thin neon edge, tinted by `strength`.
pub(super) fn glass(p: &Painter, r: Rect, radius: f32, tint: Color32, strength: f32) {
    p.rect_filled(r, radius, Color32::from_rgba_unmultiplied(0x10, 0x08, 0x22, 214));
    if strength > 0.0 {
        crate::widgets::rounded_vgradient(p, r, radius, tint.gamma_multiply(0.13 * strength), Color32::TRANSPARENT);
    }
    p.rect_stroke(r, radius, Stroke::new(1.0, CYAN.lerp_to_gamma(VIOLET, 0.4).gamma_multiply(0.45)), StrokeKind::Inside);
}

/// One pad's rubber: black, lit from above, and from beneath by what plays.
pub(super) fn rubber(p: &Painter, r: Rect, light: Color32, glow: f32, down: bool) {
    const RADIUS: f32 = 11.0;
    p.rect_filled(r.translate(vec2(0.0, 3.0)).expand(1.0), RADIUS + 1.0, Color32::from_black_alpha(115));
    crate::widgets::rounded_vgradient(p, r, RADIUS, Color32::from_rgb(0x2a, 0x2a, 0x30), Color32::from_rgb(0x0b, 0x0b, 0x0d));
    if glow > 0.0 {
        crate::widgets::rounded_vgradient(p, r, RADIUS, light.gamma_multiply(0.30 * glow), light.gamma_multiply(0.62 * glow));
        p.rect_stroke(r, RADIUS, Stroke::new(2.0, light.gamma_multiply(glow)), StrokeKind::Inside);
    }
    let edge = r.shrink(1.0);
    p.line_segment(
        [edge.left_top() + vec2(RADIUS, 0.0), edge.right_top() - vec2(RADIUS, 0.0)],
        Stroke::new(1.2, Color32::from_white_alpha(if down { 10 } else { 52 })),
    );
    p.rect_stroke(r, RADIUS, Stroke::new(1.0, Color32::from_black_alpha(217)), StrokeKind::Outside);
    if down {
        p.rect_filled(r, RADIUS, Color32::from_black_alpha(72));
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

/// A button that is lit while what it switches is on.
pub(super) fn lit_button(ui: &mut Ui, text: &str, on: bool) -> egui::Response {
    let resp = ui.add(egui::Button::new(text).selected(on));
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, text));
    resp
}

/// The heading of a group of controls.
pub(super) fn heading(ui: &mut Ui, text: &str) {
    ui.label(egui::RichText::new(text).font(crate::theme::bold(11.5)).color(CYAN));
}
