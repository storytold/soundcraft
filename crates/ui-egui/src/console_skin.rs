//! The look of the console's faders and knobs: pictures of a fader plate, its slot, its cap and a knob, given by the owner of
//! Orion-Studio (`assets/console`). They are only drawn: what the controls do, their marks and their numbers are `widgets.rs`'.

use egui::{Color32, Painter, Pos2, Rect, Stroke, TextureHandle, TextureId, pos2, vec2};

/// Text and marks on the plate, which is dark in every theme.
pub(crate) const ON_PLATE: Color32 = Color32::from_gray(208);

/// How wide the cap's picture is beside its height.
pub(crate) const CAP_ASPECT: f32 = 284.0 / 574.0;
/// Where the groove across the cap is: it is what shows the level.
const GROOVE: f32 = 0.478;
/// The ends of the plate, which hold its screws, and of the slot, beside their width: they keep their shape, and what is
/// between them stretches.
const PLATE_END: f32 = 0.2;
const SLOT_END: f32 = 0.6;
const SLOT_WIDTH: f32 = 10.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Part {
    Plate,
    Slot,
    Cap,
    Knob,
}

impl Part {
    fn file(self) -> &'static [u8] {
        match self {
            Self::Plate => include_bytes!("../../../assets/console/fader-plate.png"),
            Self::Slot => include_bytes!("../../../assets/console/fader-slot.png"),
            Self::Cap => include_bytes!("../../../assets/console/fader-cap.png"),
            Self::Knob => include_bytes!("../../../assets/console/knob.png"),
        }
    }

    /// The picture `width` pixels wide, its colours multiplied by their opacity.
    fn sized(self, width: u32) -> Option<egui::ColorImage> {
        let mut img = image::load_from_memory(self.file()).ok()?.to_rgba8();
        for p in img.pixels_mut() {
            let a = u16::from(p.0[3]);
            for c in &mut p.0[..3] {
                *c = (u16::from(*c) * a / 255) as u8;
            }
        }
        let height = (img.height() * width).div_ceil(img.width()).max(1);
        let img = image::imageops::resize(&img, width, height, image::imageops::FilterType::CatmullRom);
        Some(egui::ColorImage::from_rgba_premultiplied([width as usize, height as usize], img.as_raw()))
    }
}

/// The part as wide as it is drawn: a picture many times too large would shimmer. Made once for each width.
fn texture(p: &Painter, part: Part, width: f32) -> Option<TextureId> {
    let px = (width * p.pixels_per_point()).round().clamp(1.0, 1024.0) as u32;
    let id = egui::Id::unique(("console_skin", part, px));
    if let Some(made) = p.ctx().data(|d| d.get_temp::<Option<TextureHandle>>(id)) {
        return made.map(|t| t.id());
    }
    let made = part.sized(px).map(|img| p.ctx().load_texture(format!("console {part:?} {px}"), img, egui::TextureOptions::LINEAR));
    let found = made.as_ref().map(TextureHandle::id);
    p.ctx().data_mut(|d| d.insert_temp(id, made));
    found
}

/// `part` in `r`: its two ends, `end` high, in their own proportions, and the rest stretched between them. `v` is how much of the
/// picture an end takes.
fn stretched(p: &Painter, part: Part, r: Rect, end: f32, v: f32) {
    let Some(t) = texture(p, part, r.width()) else { return };
    let end = end.min(r.height() * 0.5);
    let (a, b) = (r.min.y + end, r.max.y - end);
    for ((y0, y1), (v0, v1)) in [((r.min.y, a), (0.0, v)), ((a, b), (v, 1.0 - v)), ((b, r.max.y), (1.0 - v, 1.0))] {
        p.image(t, Rect::from_min_max(pos2(r.min.x, y0), pos2(r.max.x, y1)), Rect::from_min_max(pos2(0.0, v0), pos2(1.0, v1)), Color32::WHITE);
    }
}

/// The plate a fader slides on, over `r`, and its slot round `travel`, where the cap's groove goes.
pub(crate) fn fader_plate(p: &Painter, r: Rect, travel: Rect) {
    stretched(p, Part::Plate, r, r.width() * PLATE_END, PLATE_END * 263.0 / 1191.0);
    let slot = Rect::from_center_size(travel.center(), vec2(SLOT_WIDTH, travel.height() + 12.0));
    stretched(p, Part::Slot, slot, SLOT_WIDTH * SLOT_END, SLOT_END * 52.0 / 880.0);
}

/// The fader's cap, `height` high, with its groove at `at`. Its rectangle.
pub(crate) fn fader_cap(p: &Painter, at: Pos2, height: f32) -> Rect {
    let size = vec2(height * CAP_ASPECT, height);
    let r = Rect::from_min_size(at - vec2(size.x * 0.5, height * GROOVE), size);
    for (grow, dark) in [(2.5, 40), (1.0, 70)] {
        p.rect_filled(r.translate(vec2(0.0, 2.0)).expand(grow), 4.0 + grow, Color32::from_black_alpha(dark));
    }
    if let Some(t) = texture(p, Part::Cap, size.x) {
        p.image(t, r, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
    }
    // Light in the groove, so that the level is read at a glance.
    p.hline(r.min.x + 2.0..=r.max.x - 2.0, at.y, Stroke::new(1.0, Color32::from_white_alpha(190)));
    r
}

/// A knob of radius `rad` turned to `angle`. The light on it stays where it is: only its white mark turns.
pub(crate) fn knob(p: &Painter, c: Pos2, rad: f32, angle: f32) {
    p.circle_filled(c + vec2(0.0, 1.5), rad + 0.5, Color32::from_black_alpha(90));
    let r = Rect::from_center_size(c, egui::Vec2::splat(2.0 * rad));
    if let Some(t) = texture(p, Part::Knob, r.width()) {
        p.image(t, r, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
    }
    // The disc is a little left of and above the middle of its skirt.
    let d = vec2(angle.cos(), angle.sin());
    p.line_segment([c + d * rad * 0.12, c + d * rad * 0.8], Stroke::new((rad * 0.13).clamp(1.5, 3.0), Color32::from_gray(238)));
}

#[cfg(test)]
mod tests {
    use super::Part;

    #[test]
    fn every_picture_is_read_and_sized() {
        for part in [Part::Plate, Part::Slot, Part::Cap, Part::Knob] {
            let img = part.sized(20).unwrap();
            assert_eq!(img.size[0], 20, "{part:?}");
            assert!(img.size[1] >= 20 && img.pixels.iter().any(|p| p.a() > 250), "{part:?}");
        }
    }
}
