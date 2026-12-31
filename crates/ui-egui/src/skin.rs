//! The looks a built-in plugin's window can have besides the drawn one: pictures of knobs and faceplates
//! (`assets/skins/`), and the drawing round them. A look changes how a window's controls look, never where they
//! are or what they do.

use std::collections::HashMap;

use craft_theme::Mode;
use craft_ui::primitives::textures::{
    CachedTexture, LoadFailure, LoaderOptions, Priority, Revision, TextureBudget, TextureLoader, TextureState, TextureStoreOptions,
};
use egui::{Align2, Color32, ColorImage, CornerRadius, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke, Ui, Vec2, pos2, vec2};
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, RgbImage};

use crate::theme::{Tokens, bold, is_light, mono};
use crate::widgets::rounded_vgradient;

mod choice;
pub use choice::{Look, PluginSkins};
pub(crate) use choice::{command, menu};

/// The window a look's wear was drawn for: it leaves the words and boxes there free.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Window {
    Equalizer,
    SingleBand,
}

impl Window {
    /// The knobs in it, by their radius and whether they have a coloured cap.
    fn knobs(self) -> &'static [(f32, bool)] {
        match self {
            Self::Equalizer => &[(18.0, false), (20.0, false), (22.0, true), (12.0, true), (22.0, false), (12.0, false)],
            Self::SingleBand => &[(25.0, true), (25.0, false), (13.0, true), (15.0, false)],
        }
    }
}

/// How far a wear picture reaches past the panels it is drawn for, on each side.
const WEAR_MARGIN: f32 = 8.0;

/// How far the worn outer edge reaches into a faceplate, and the share of its picture's width that the rows of the left
/// and right sides fill.
const EDGE: f32 = 12.0;
const EDGE_SIDES: f32 = 1111.0 / 1904.0;

/// Positions of a knob in its picture, and how they stand in it.
const FRAMES: u32 = 55;
const COLUMNS: u32 = 11;
const ROWS: u32 = 5;
/// The part of a position that its coloured cap is in: the middle and half the side of a square, and the radius of the
/// round part, in shares of the position's side. The knob's body covers the round part's edge.
const CAP_MIDDLE: [f32; 2] = [0.5, 0.475];
const CAP_HALF: f32 = 0.24;
const CAP_RADIUS: f32 = 0.235;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Art {
    Plate,
    /// The worn outer edge of a faceplate: its top, bottom, left and right in rows, each with the window's edge on top.
    Edge,
    Wear(Window),
    Parts,
    /// A knob's positions, each `side` pixels wide; with `cap`, the grey that takes the cap's colour stands below them.
    Knob {
        side: u32,
        cap: bool,
    },
}

/// One picture as it is shown: for one look, theme and display scale (percent).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Picture {
    art: Art,
    hardware: bool,
    light: bool,
    scale: u32,
}

macro_rules! art {
    ($name:literal) => {
        include_bytes!(concat!("../../../assets/skins/", $name, ".jpg"))
    };
}

impl Picture {
    /// The pictures that `window` is drawn with in one look and theme, at `scale` pixels a point.
    fn all(window: Window, hardware: bool, light: bool, scale: f32) -> Vec<Self> {
        let mut arts = vec![Art::Plate, Art::Wear(window)];
        if hardware {
            arts.extend([Art::Parts, Art::Edge]);
        }
        arts.extend(window.knobs().iter().map(|(radius, cap)| Art::Knob { side: side(*radius, scale), cap: *cap }));
        let scale = (scale * 100.0).round() as u32;
        // What both looks have alike is held once.
        let alike = |art| matches!(art, Art::Plate) || light && matches!(art, Art::Knob { cap: false, .. });
        arts.into_iter().map(|art| Self { art, hardware: hardware && !alike(art), light, scale }).collect()
    }

    fn file(self) -> &'static [u8] {
        match (self.art, self.hardware, self.light) {
            (Art::Plate, _, false) => art!("plate-dark"),
            (Art::Plate, _, true) => art!("plate-light"),
            (Art::Edge, _, false) => art!("edge-dark"),
            (Art::Edge, _, true) => art!("edge-light"),
            (Art::Wear(Window::Equalizer), false, false) => art!("wear-eq-metal-dark"),
            (Art::Wear(Window::Equalizer), false, true) => art!("wear-eq-metal-light"),
            (Art::Wear(Window::Equalizer), true, false) => art!("wear-eq-hardware-dark"),
            (Art::Wear(Window::Equalizer), true, true) => art!("wear-eq-hardware-light"),
            (Art::Wear(Window::SingleBand), false, false) => art!("wear-eq1-metal-dark"),
            (Art::Wear(Window::SingleBand), false, true) => art!("wear-eq1-metal-light"),
            (Art::Wear(Window::SingleBand), true, false) => art!("wear-eq1-hardware-dark"),
            (Art::Wear(Window::SingleBand), true, true) => art!("wear-eq1-hardware-light"),
            (Art::Parts, _, false) => art!("parts-dark"),
            (Art::Parts, _, true) => art!("parts-light"),
            (Art::Knob { cap: true, .. }, false, false) => art!("metal-dark-knob-capped"),
            (Art::Knob { cap: true, .. }, false, true) => art!("metal-light-knob-capped"),
            (Art::Knob { cap: true, .. }, true, false) => art!("hardware-dark-knob-capped"),
            (Art::Knob { cap: true, .. }, true, true) => art!("hardware-light-knob-capped"),
            (Art::Knob { cap: false, .. }, true, false) => art!("hardware-dark-knob"),
            // Both looks have the same plain knob in light.
            (Art::Knob { cap: false, .. }, false, false) => art!("metal-dark-knob"),
            (Art::Knob { cap: false, .. }, _, true) => art!("metal-light-knob"),
        }
    }

    /// Reads the picture at the size the display needs. Slow: for a background job. It scales with `DynamicImage`, which
    /// the image crate compiles itself: `imageops::resize` would be built here, without optimisation in a dev build.
    fn read(self) -> Option<ColorImage> {
        let sheet = image::load_from_memory_with_format(self.file(), ImageFormat::Jpeg)
            .inspect_err(|e| log::warn!("skin picture {:?}: {e}", self.art))
            .ok()?;
        // The files hold two pixels a point.
        let fit = |side: u32| if self.scale < 200 { (side * self.scale).div_ceil(200) } else { side };
        match self.art {
            Art::Plate => {
                let all = sheet.resize_exact(fit(sheet.width()), fit(sheet.height()), FilterType::Triangle).into_rgb8();
                Some(ColorImage::from_rgb([all.width() as usize, all.height() as usize], all.as_raw()))
            }
            Art::Knob { side, cap } => Some(knob_sheet(&sheet, side, cap)),
            _ => {
                let half = sheet.resize_exact(fit(sheet.width()), 2 * fit(sheet.height() / 2), FilterType::Triangle).into_rgb8();
                let height = half.height() / 2;
                let mut out = ColorImage::filled([half.width() as usize, height as usize], Color32::TRANSPARENT);
                layer(&half, height, &mut out);
                Some(out)
            }
        }
    }
}

/// Joins a layer's two halves into the top of `out`: its colour times its cover above its cover. Where the colour is
/// more than the cover, it adds light to what is below.
fn layer(halves: &RgbImage, height: u32, out: &mut ColorImage) {
    let width = halves.width();
    for (y, row) in (0..height).zip(out.pixels.chunks_exact_mut(width.max(1) as usize)) {
        for (x, to) in (0..width).zip(row) {
            let ([r, g, b], cover) = (halves.get_pixel(x, y).0, halves.get_pixel(x, y + height).0[0]);
            // What a clear part picks up when the file is packed.
            if cover > 3 || r.max(g).max(b) > 8 {
                *to = Color32::from_rgba_premultiplied(r, g, b, cover);
            }
        }
    }
}

/// Where a cap's square starts in a position `side` pixels wide, and its side.
fn cap_square(side: u32) -> ([u32; 2], u32) {
    let at = |middle: f32| ((middle - CAP_HALF) * side as f32).round() as u32;
    (CAP_MIDDLE.map(at), (2.0 * CAP_HALF * side as f32).round() as u32)
}

fn knob_sheet(sheet: &DynamicImage, side: u32, cap: bool) -> ColorImage {
    let (width, height) = (COLUMNS * side, ROWS * side);
    let parts = if cap { 3 } else { 2 };
    let sheet = sheet.resize_exact(width, parts * height, FilterType::Lanczos3).into_rgb8();
    let (from, small) = cap_square(side);
    let below = if cap { ROWS * small } else { 0 };
    let mut out = ColorImage::filled([width as usize, (height + below) as usize], Color32::TRANSPARENT);
    layer(&sheet, height, &mut out);
    if cap {
        let middle = CAP_MIDDLE.map(|m| m * side as f32);
        for (x, y) in (0..COLUMNS * small).flat_map(|x| (0..below).map(move |y| (x, y))) {
            let (left, top) = (from[0] + x % small, from[1] + y % small);
            let away = vec2(left as f32 + 0.5 - middle[0], top as f32 + 0.5 - middle[1]).length();
            let cover = (CAP_RADIUS * side as f32 - away + 0.5).clamp(0.0, 1.0);
            let grey = f32::from(sheet.get_pixel(x / small * side + left, 2 * height + y / small * side + top).0[0]) * cover;
            out[(x as usize, (height + y) as usize)] = Color32::from_rgba_premultiplied(grey as u8, grey as u8, grey as u8, (255.0 * cover) as u8);
        }
    }
    out
}

/// What a look draws a window with, all its pictures at hand.
pub(crate) struct Skin {
    pub hardware: bool,
    /// Plain shapes, without any picture.
    pub flat: bool,
    light: bool,
    pictures: Vec<(Art, CachedTexture)>,
}

/// The room for pictures on the graphics card: the window at double scale, with room for a second look.
const BUDGET: usize = 128 * 1024 * 1024;

/// How many seconds the pictures stay that no window shows any more, for someone who goes back and forth.
const KEPT: f64 = 30.0;

/// The pictures on the graphics card or on their way there, and when a window last asked for each.
type Asked = HashMap<Picture, f64>;

/// Drops the pictures no window has shown for a while. For after the windows of a pass are drawn.
pub(crate) fn let_go(ctx: &egui::Context) {
    let now = ctx.input(|i| i.time);
    let (kept, dropped, oldest) = ctx.data_mut(|d| {
        let asked = d.get_temp_mut_or_default::<Asked>(egui::Id::NULL);
        let before = asked.len();
        asked.retain(|_, at| now - *at < KEPT);
        let oldest = asked.values().copied().fold(now, f64::min);
        let dropped = asked.len() < before;
        (if dropped { asked.clone() } else { Asked::new() }, dropped, oldest)
    });
    if dropped {
        loader(ctx).retain(ctx, |picture| kept.contains_key(picture));
    }
    if oldest < now {
        ctx.request_repaint_after_secs((KEPT - (now - oldest)) as f32 + 0.1);
    }
}

/// The side in points of the picture of a knob of `radius`: the knob in the middle, with room for its shadow.
fn knob_size(radius: f32) -> f32 {
    radius * 8.0 / 2.2 * 1.07
}

fn hex(rgba: u32) -> Color32 {
    let [r, g, b, a] = rgba.to_be_bytes();
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// The warm light of the Hardware look's boxes and keys, and the Metal look's bright readings.
const AMBER: u32 = 0xffc876ff;
const READING: u32 = 0xeef3f5ff;

/// `color` for the large shapes of the Flat look, where white would glare on the dark panels.
fn soft(color: Color32) -> Color32 {
    if color == Tokens::current().text && !is_light() { hex(0xe2e2e2ff) } else { color }
}

fn loader(ctx: &egui::Context) -> TextureLoader<Picture> {
    let budget = TextureBudget::new(BUDGET, 128).uploads(1, BUDGET);
    TextureLoader::in_context(ctx, "skins", LoaderOptions::new().store(TextureStoreOptions::thumbnails().budget(budget)))
}

impl Skin {
    /// What draws `window` in `look`, or `None` to draw it as ever: for the stock look, and until every picture of the
    /// window is ready, so that it changes over in one go.
    pub fn of(ui: &Ui, look: Look, window: Window) -> Option<Self> {
        match look {
            Look::Stock => return None,
            Look::Flat => return Some(Self { hardware: false, flat: true, light: is_light(), pictures: Vec::new() }),
            Look::Metal | Look::Hardware => {}
        }
        let ctx = ui.ctx();
        let (hardware, light, scale) = (look == Look::Hardware, is_light(), ctx.pixels_per_point());
        let wanted = Picture::all(window, hardware, light, scale);
        let now = ctx.input(|i| i.time);
        ctx.data_mut(|d| d.get_temp_mut_or_default::<Asked>(egui::Id::NULL).extend(wanted.iter().map(|picture| (*picture, now))));
        let loader = loader(ctx);
        let mut pictures = Vec::with_capacity(wanted.len());
        for picture in &wanted {
            let picture = *picture;
            let read = || move |_: &_| picture.read().map(Into::into).ok_or(LoadFailure::Unreadable);
            if let TextureState::Ready(texture) = loader.request(ctx, &picture, Revision::of(&0u8), Priority::VISIBLE, read) {
                pictures.push((picture.art, texture));
            }
        }
        (pictures.len() == wanted.len()).then_some(Self { hardware, flat: false, light, pictures })
    }

    fn picture(&self, art: Art) -> Option<CachedTexture> {
        self.pictures.iter().find(|(a, _)| *a == art).map(|(_, texture)| *texture)
    }

    /// Dark in the dark theme, light in the light one.
    fn pick(&self, dark: u32, light: u32) -> Color32 {
        hex(if self.light { light } else { dark })
    }

    /// The metal behind all of a window's content.
    pub fn plate(&self, ui: &Ui) {
        let Some(plate) = self.picture(Art::Plate) else { return };
        let rect = ui.clip_rect().intersect(ui.max_rect().expand(12.0));
        let size = plate.size_vec2();
        // As large as covers the window, its shape kept.
        let zoom = (rect.width() / size.x).max(rect.height() / size.y);
        let uv = Rect::from_min_size(Pos2::ZERO, rect.size() / size / zoom);
        let corner = ui.visuals().window_corner_radius;
        let corners = CornerRadius { nw: 0, ne: 0, ..corner };
        ui.painter().add(egui::epaint::RectShape::filled(rect, corners, Color32::WHITE).with_texture(plate.id, uv));
        if self.hardware {
            self.edge(ui.painter(), rect);
        } else {
            ui.painter().rect_filled(rect, corners, self.pick(0x1c1c1e8c, 0xd3d6da80));
        }
    }

    /// The wear along the four sides of a faceplate that fills `rect`, as long as each side is.
    fn edge(&self, p: &Painter, rect: Rect) {
        let Some(edge) = self.picture(Art::Edge) else { return };
        let mut mesh = Mesh::with_texture(edge.id);
        let (right, down) = (vec2(EDGE, 0.0), vec2(0.0, EDGE));
        for (row, from, to, inward, long) in [
            (0u8, rect.left_top(), rect.right_top(), down, 1.0),
            (1, rect.left_bottom(), rect.right_bottom(), -down, 1.0),
            (2, rect.left_top(), rect.left_bottom(), right, EDGE_SIDES),
            (3, rect.right_top(), rect.right_bottom(), -right, EDGE_SIDES),
        ] {
            let first = mesh.vertices.len() as u32;
            let (top, bottom) = (f32::from(row) / 4.0, f32::from(row + 1) / 4.0);
            for (pos, uv) in [(from, pos2(0.0, top)), (to, pos2(long, top)), (to + inward, pos2(long, bottom)), (from + inward, pos2(0.0, bottom))] {
                mesh.vertices.push(egui::epaint::Vertex { pos, uv, color: Color32::WHITE });
            }
            mesh.add_triangle(first, first + 1, first + 2);
            mesh.add_triangle(first, first + 2, first + 3);
        }
        p.add(mesh);
    }

    /// The paint of a panel in the Flat look; `band` is the colour of what it holds.
    pub fn paint(band: Option<Color32>) -> Color32 {
        let t = Tokens::current();
        band.map_or(t.panel_bg, |band| t.window_bg.lerp_to_gamma(band, if is_light() { 0.13 } else { 0.17 }))
    }

    /// A painted panel, for the Flat look in the paint of `band`. The Hardware look has none: its faceplate is one piece.
    pub fn face(&self, p: &Painter, rect: Rect, band: Option<Color32>) {
        if self.hardware {
            return;
        }
        if self.flat {
            p.rect_filled(rect, 4.0, Self::paint(band));
            return;
        }
        let shadow = egui::Shadow { offset: [0, 2], blur: 5, spread: 0, color: Color32::from_black_alpha(89) };
        p.add(shadow.as_shape(rect, 6.0));
        p.rect_filled(rect, 6.0, self.pick(0x0f0f10ff, 0x63666cff));
        p.rect_filled(rect.shrink(1.0), 5.0, self.pick(0x2a2b2eff, 0xd2d4d8ff));
        rounded_vgradient(p, rect.shrink(1.0), 5.0, self.pick(0x3a3c40c0, 0xf0f1f3b8), self.pick(0x232427d0, 0xcfd1d6b8));
        p.hline(rect.shrink(6.0).x_range(), rect.top() + 1.5, Stroke::new(1.0, self.pick(0xffffff14, 0xffffffb0)));
    }

    /// A groove in the Hardware look's faceplate from `a` to `b`, straight down or across.
    pub fn groove(&self, p: &Painter, a: Pos2, b: Pos2) {
        if self.hardware {
            let aside = if a.x == b.x { vec2(1.0, 0.0) } else { vec2(0.0, 1.0) };
            p.line_segment([a, b], Stroke::new(1.0, self.pick(0x00000099, 0x0000006b)));
            p.line_segment([a + aside, b + aside], Stroke::new(1.0, self.pick(0xffffff1f, 0xffffffa8)));
        }
    }

    /// The wear on the panels of `window`, which fill `panels`: over their paint, under everything on them.
    pub fn wear(&self, p: &Painter, window: Window, panels: Rect) {
        if let Some(wear) = self.picture(Art::Wear(window)) {
            p.image(wear.id, panels.expand(WEAR_MARGIN), wear.uv(), Color32::WHITE);
        }
    }

    /// The light on a painted key or bar: brighter at the top.
    pub fn sheen(&self, p: &Painter, rect: Rect, radius: f32) {
        if !self.hardware && !self.flat {
            rounded_vgradient(p, rect, radius, Color32::from_white_alpha(44), Color32::from_black_alpha(34));
        }
    }

    /// A knob of `radius` round `c` turned to `at` (0 to 1), in place of the drawn one: `from` is where its arc starts,
    /// `color` the arc's, `cap` the cap's.
    pub fn knob(&self, p: &Painter, (c, radius): (Pos2, f32), [from, at]: [f32; 2], [color, text]: [Color32; 2], cap: Option<Color32>) {
        let big = radius > 14.0;
        // Clear of the knob's side, which the picture shows below its top.
        let ring = radius * 1.36 + if big { 1.0 } else { 1.5 };
        let spot = |share: f32, r: f32| c + r * Vec2::angled(crate::knob::angle(share));
        if self.hardware {
            for i in 0..=10u8 {
                let long = i % 5 == 0;
                let length = if big { [4.0, 6.5] } else { [2.6, 4.5] }[usize::from(long)];
                let ends = [spot(f32::from(i) / 10.0, ring), spot(f32::from(i) / 10.0, ring + length)];
                p.line_segment(ends, Stroke::new(if long { 1.7 } else { 1.0 }, text));
            }
        } else {
            let width = if big { 3.5 } else { 3.0 };
            let arc = |a: f32, b: f32| (0..=40).map(|i| spot(egui::lerp(a..=b, i as f32 / 40.0), ring)).collect::<Vec<_>>();
            if self.light {
                p.add(Shape::line(arc(0.0, 1.0), Stroke::new(width + 1.6, hex(0x6c6f76ff))));
            }
            p.add(Shape::line(arc(0.0, 1.0), Stroke::new(width, self.pick(0x0c0c0dff, 0xcbcdd2ff))));
            if (at - from).abs() > 0.004 {
                p.add(Shape::line(arc(from, at), Stroke::new(width, color)));
            }
        }
        let scale = p.pixels_per_point();
        let pixels = side(radius, scale);
        let Some(sheet) = self.picture(Art::Knob { side: pixels, cap: cap.is_some() }) else { return };
        let i = (at.clamp(0.0, 1.0) * (FRAMES - 1) as f32).round() as u32;
        let cell = vec2((i % COLUMNS) as f32, (i / COLUMNS) as f32);
        // On whole pixels, so that one of the picture's is one of the display's.
        let zoom = (knob_size(radius) * scale).round().max(1.0) / pixels as f32;
        let min = ((c - Vec2::splat(pixels as f32 * zoom / scale / 2.0)).to_vec2() * scale).round() / scale;
        // The sheet as it was read: a graphics card that takes no picture that large has it smaller.
        let below = if cap.is_some() { ROWS * cap_square(pixels).1 } else { 0 };
        let all = vec2((COLUMNS * pixels) as f32, (ROWS * pixels + below) as f32);
        let part = |from: Vec2, to: Vec2, size: f32, tint: Color32| {
            let uv = Rect::from_min_size((from / all).to_pos2(), Vec2::splat(size) / all);
            p.image(sheet.id, Rect::from_min_size((min + to * zoom / scale).to_pos2(), Vec2::splat(size * zoom / scale)), uv, tint);
        };
        if let Some(cap) = cap {
            let ([left, top], small) = cap_square(pixels);
            let below = vec2(0.0, (ROWS * pixels) as f32);
            part(below + cell * small as f32, vec2(left as f32, top as f32), small as f32, cap);
        }
        part(cell * pixels as f32, Vec2::ZERO, pixels as f32, Color32::WHITE);
    }

    /// The knob of the Flat look: a disc in the arc's colour, grey while it is out of use.
    pub fn disc(&self, p: &Painter, (c, radius): (Pos2, f32), [from, at]: [f32; 2], color: Option<Color32>) {
        let t = Tokens::current();
        let big = radius > 18.0;
        let ring = radius + if big { 6.0 } else { 4.5 };
        let spot = |share: f32, r: f32| c + r * Vec2::angled(crate::knob::angle(share));
        let arc = |a: f32, b: f32| (0..=40).map(|i| spot(egui::lerp(a..=b, i as f32 / 40.0), ring)).collect::<Vec<_>>();
        p.add(Shape::line(arc(0.0, 1.0), Stroke::new(1.2, t.knob_ring)));
        if (at - from).abs() > 0.004 {
            p.add(Shape::line(arc(from, at), Stroke::new(3.4, color.unwrap_or(t.text_dim))));
        }
        let fill = color.map_or(t.knob_ring, soft);
        // A knob that does nothing now has the pointer of the others.
        let pointer = if color.is_some() { t.text_on(fill) } else { t.window_bg };
        p.circle_filled(c, radius, fill);
        p.line_segment([spot(at, radius * 0.28), spot(at, radius * 0.94)], Stroke::new(if big { 3.4 } else { 2.6 }, pointer));
    }

    /// The font for words that are in `font` in the other looks: larger and heavier in the Flat one.
    pub fn font(&self, font: FontId) -> FontId {
        if self.flat { bold(font.size * 1.1) } else { font }
    }

    /// The row a choice's keys lie in, in the Flat look: `color` is the chosen key's.
    pub fn row(&self, p: &Painter, rect: Rect, color: Color32) {
        p.rect_filled(rect, 4.0, Tokens::current().panel_bg.lerp_to_gamma(color, if self.light { 0.26 } else { 0.32 }));
    }

    /// A value in the Flat look, which has no box: on the panel.
    pub fn words(&self, p: &Painter, rect: Rect, value: &str) {
        p.text(rect.center(), Align2::CENTER_CENTER, value, bold(13.0), Tokens::current().text);
    }

    /// The box a value stands in.
    pub fn reading(&self, p: &Painter, rect: Rect, value: &str) {
        p.rect_filled(rect.translate(vec2(0.0, 1.0)), 4.0, self.pick(0xffffff26, 0xffffffb8));
        if self.hardware {
            rounded_vgradient(p, rect, 3.0, hex(0x050505ff), hex(0x15100aff));
        } else {
            rounded_vgradient(p, rect, 4.0, hex(0x050607ff), hex(0x0c0f11ff));
        }
        let ink = hex(if self.hardware { AMBER } else { READING });
        p.with_clip_rect(rect.intersect(p.clip_rect())).text(rect.center(), Align2::CENTER_CENTER, value, mono(11.0), ink);
    }

    /// A key of a row of choices, and the ink on it. One that is `on` is grey while what it belongs to isn't `lit`.
    pub fn key(&self, p: &Painter, rect: Rect, [on, lit]: [bool; 2], text: Color32) -> Color32 {
        if on && !lit {
            let fill = Tokens::current().text_dim;
            p.rect_filled(rect, 2.0, fill);
            return Tokens::current().text_on(fill);
        }
        if on {
            rounded_vgradient(p, rect, 2.0, hex(0xffd79aff), hex(0xff9d3cff));
            return hex(0x1a0d00ff);
        }
        rounded_vgradient(p, rect, 2.0, self.pick(0x4a4c50ff, 0xf5f6f7ff), self.pick(0x2b2c2fff, 0xbfc1c6ff));
        text
    }

    /// One of the small parts: its place in the picture, in points.
    fn part(&self, p: &Painter, from: Rect, to: Rect) {
        let Some(parts) = self.picture(Art::Parts) else { return };
        let all = vec2(296.0, 92.0);
        let uv = Rect::from_min_max((from.min.to_vec2() / all).to_pos2(), (from.max.to_vec2() / all).to_pos2());
        p.image(parts.id, to, uv, Color32::WHITE);
    }

    /// Draws a display's `body` in the colours it has in the look: behind dark glass SoundCraft's dark ones, whatever the theme.
    pub fn display<R>(&self, body: impl FnOnce() -> R) -> R {
        if self.flat { body() } else { crate::theme::in_dark(body) }
    }

    /// A lever switch round `c`.
    pub fn lever(&self, p: &Painter, c: Pos2, up: bool) {
        let from = Rect::from_min_size(pos2(if up { 76.0 } else { 0.0 }, 0.0), vec2(76.0, 91.0));
        self.part(p, from, Rect::from_center_size(c, vec2(38.0, 45.5)));
    }

    /// A lamp round `c`.
    pub fn lamp(&self, p: &Painter, c: Pos2, on: bool) {
        let from = Rect::from_min_size(pos2(if on { 200.0 } else { 152.0 }, 0.0), Vec2::splat(48.0));
        self.part(p, from, Rect::from_center_size(c, Vec2::splat(32.0)));
        if on {
            let mut glow = Mesh::default();
            glow.colored_vertex(c, hex(0xff7a2a66));
            for i in 0..=24u32 {
                glow.colored_vertex(c + 10.5 * Vec2::angled(i as f32 / 24.0 * std::f32::consts::TAU), Color32::TRANSPARENT);
                if i > 0 {
                    glow.add_triangle(0, i, i + 1);
                }
            }
            p.add(glow);
        }
    }

    /// The screws in the lower corners of the Hardware look's faceplate, whose panels fill `panels`.
    pub fn screws(&self, p: &Painter, panels: Rect) {
        if self.hardware {
            for c in [panels.left_bottom() + vec2(7.0, -5.0), panels.right_bottom() + vec2(-7.0, -5.0)] {
                self.part(p, Rect::from_min_size(pos2(248.0, 0.0), Vec2::splat(48.0)), Rect::from_center_size(c, Vec2::splat(26.0)));
            }
        }
    }

    /// The frame of a dark display in `rect`, [`Look::frame`] wide.
    pub fn frame(&self, p: &Painter, rect: Rect) {
        if !self.flat {
            rounded_vgradient(p, rect, 9.0, self.pick(0x08090aff, 0x6d7076ff), self.pick(0x3b3d41ff, 0xf3f4f6ff));
        }
    }

    /// The reflection on a display's glass: once under what the display shows, and `over` it once more, fainter.
    pub fn glare(&self, p: &Painter, glass: Rect, over: bool) {
        if self.flat {
            return;
        }
        if !over {
            // A little darker than the plot on its own; more would leave its numbers hard to read.
            p.rect_filled(glass, 6.0, hex(0x040a1033));
        }
        // How far out the light goes evenly and where it has faded out, in shares of the reflection's size.
        let (inner, outer, bright) = if self.hardware { (0.66, 0.98, [0.46, 0.36]) } else { (0.73, 0.95, [0.42, 0.32]) };
        let strength = match (over, self.hardware) {
            (true, _) => 0.08,
            (false, true) => 0.3,
            (false, false) => 0.28,
        };
        let reach = glass.size() * vec2(0.74, 0.96);
        let fade = |share: f32| {
            if share <= inner {
                egui::lerp(bright[0]..=bright[1], share / inner)
            } else {
                let k = ((share - inner) / (outer - inner)).clamp(0.0, 1.0);
                bright[1] * (1.0 - k * k * (3.0 - 2.0 * k))
            }
        };
        const RAYS: u32 = 48;
        const RINGS: u32 = 14;
        const CORNER: f32 = 6.0;
        let mut mesh = Mesh::default();
        for ray in 0..=RAYS {
            let to = Vec2::angled(ray as f32 / RAYS as f32 * std::f32::consts::FRAC_PI_2) * reach;
            // The glass's own round corner is where the light starts.
            let along = (to.x + to.y) / to.length();
            let start = CORNER * (along - (along * along - 1.0).max(0.0).sqrt()) / to.length();
            for ring in 0..=RINGS {
                let share = if ring == 0 { start } else { inner + (outer - inner) * (ring - 1) as f32 / (RINGS - 1) as f32 };
                let alpha = (255.0 * strength * fade(share)).round() as u8;
                mesh.colored_vertex(glass.min + to * share, Color32::from_white_alpha(alpha));
                if ray > 0 && ring > 0 {
                    let at = ray * (RINGS + 1) + ring;
                    let before = at - RINGS - 1;
                    mesh.add_triangle(before - 1, before, at);
                    mesh.add_triangle(before - 1, at, at - 1);
                }
            }
        }
        p.add(mesh);
    }
}

/// The side in pixels of a knob's picture on a display of `scale`; past the file's own size the display enlarges it.
fn side(radius: f32, scale: f32) -> u32 {
    (knob_size(radius) * scale).round().clamp(1.0, 200.0) as u32
}

/// The colours of the Flat look's windows.
fn flat_colors(mode: Mode) -> Tokens {
    let t = crate::theme::builtin_tokens(mode);
    let pick = |dark: u32, light: u32| hex(if mode == Mode::Light { light } else { dark });
    let mut eq_bands = t.eq_bands;
    if mode == Mode::Light {
        // On the tinted panels these two need to be darker to read.
        (eq_bands[3], eq_bands[4]) = (hex(0x0a6b58ff), hex(0x875800ff));
    }
    Tokens {
        window_bg: pick(0x14161cff, 0xffffffff),
        panel_bg: pick(0x20242dff, 0xeceef2ff),
        panel_bg2: pick(0x14161cff, 0xffffffff),
        slot_bg: pick(0x0d0f13ff, 0xf1f3f6ff),
        border: pick(0x4b515eff, 0x8b919dff),
        text: pick(0xf1f3f6ff, 0x14161cff),
        text_dim: pick(0xa3a9b5ff, 0x565c68ff),
        button: pick(0x2a2f3aff, 0xe3e6ebff),
        button_hi: pick(0x3a4150ff, 0xd3d7deff),
        grid_line: pick(0x2b303aff, 0xd3d7deff),
        knob_ring: pick(0x7a8293ff, 0x7a818eff),
        eq_bands,
        ..t
    }
}

fn mode() -> Mode {
    if is_light() { Mode::Light } else { Mode::Dark }
}

/// The paint behind all of a window in `look`, where it isn't the theme's.
pub(crate) fn backdrop(look: Look) -> Option<Color32> {
    (look == Look::Flat).then(|| flat_colors(mode()).window_bg)
}

/// Draws a window's `body` in the colours that go with `skin`: the theme's where there is none.
pub(crate) fn dress<R>(ui: &mut Ui, skin: Option<&Skin>, body: impl FnOnce(&mut Ui) -> R) -> R {
    let Some(skin) = skin else { return body(ui) };
    if !skin.flat {
        // The pictures have SoundCraft's own colours, and words in one the user set may not read on them.
        return crate::theme::in_colors(ui, crate::theme::builtin_tokens(mode()), body);
    }
    for style in [egui::TextStyle::Body, egui::TextStyle::Button] {
        if let Some(font) = ui.style_mut().text_styles.get_mut(&style) {
            *font = bold(font.size);
        }
    }
    crate::theme::in_colors(ui, flat_colors(mode()), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pictures keep their colours whatever the theme, so the words on them do too: in the panels and behind the glass.
    #[test]
    fn words_on_the_pictures_keep_their_colour_in_a_theme_of_the_users_own() {
        let shown = |skin: Option<&Skin>, text: Color32| {
            let mut seen = None;
            let theme = Tokens { text, ..crate::theme::builtin_tokens(Mode::Dark) };
            egui::__run_test_ui(|ui| {
                crate::theme::in_colors(ui, theme, |ui| {
                    dress(ui, skin, |ui| {
                        let words = || Tokens::current().text;
                        let glass = skin.map_or_else(words, |skin| skin.display(words));
                        seen = Some([words(), glass, ui.visuals().widgets.inactive.fg_stroke.color]);
                    });
                });
            });
            seen
        };
        let (pale, dark) = (Color32::from_gray(230), Color32::from_gray(24));
        for hardware in [false, true] {
            let skin = Skin { hardware, flat: false, light: false, pictures: Vec::new() };
            assert_eq!(shown(Some(&skin), dark), shown(Some(&skin), pale), "hardware: {hardware}");
        }
        assert_ne!(shown(None, dark), shown(None, pale), "without a skin the theme's own colours stay");
    }

    /// A look waits for all its pictures, so one that can't be read would leave its windows in the stock look.
    #[test]
    fn every_picture_can_be_read_and_shows_something() {
        for (hardware, light) in [(false, false), (false, true), (true, false), (true, true)] {
            for art in [
                Art::Plate,
                Art::Edge,
                Art::Wear(Window::Equalizer),
                Art::Wear(Window::SingleBand),
                Art::Parts,
                Art::Knob { side: 48, cap: false },
                Art::Knob { side: 48, cap: true },
            ] {
                // Both looks have one faceplate.
                if art == Art::Plate && hardware {
                    continue;
                }
                let picture = Picture { art, hardware, light, scale: 100 };
                let image = picture.read().unwrap_or_else(|| panic!("{picture:?}"));
                assert!(image.pixels.iter().any(|p| p.a() > 0), "{picture:?} is empty");
                if art != Art::Plate {
                    assert!(image.pixels.contains(&Color32::TRANSPARENT), "{picture:?} covers everything");
                }
            }
        }
    }
}
