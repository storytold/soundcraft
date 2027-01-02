//! How the Edit toolbar's own keys look: raised, with a lit top edge, and darker than the keys of the other windows. Keys
//! that belong together are joined into one group with round ends. The small keys inside the counter panels are flatter
//! and dimmer.
//!
//! Each key is craft-ui's icon button, which has the presses, the keyboard, the tooltip and the accessible name. The
//! toolbar paints the key over it: craft-ui's buttons can't be given a face of an app's own yet (craft-libs #7440).

use crate::icons;
use crate::theme::{Tokens, bold, composite, contrast_ratio};
use crate::widgets::{PRESSED_SHADE, inside, rounded_vgradient, shade, show_focus, show_focus_round, vgradient};
use craft_ui::buttons::{ActiveLook, ButtonOutput, IconButton};
use craft_ui::contract::{MemoKey, MemoProps, Props as _, Show as _};
use craft_ui::primitives::{Glyph, IconSpec};
use craft_ui::runtime::env::with_env;
use craft_ui::style::UiTokens;
use egui::{Align2, Color32, CornerRadius, Id, Painter, Rect, Response, Stroke, StrokeKind, Ui, Vec2};

/// `fill` as the toolbar's keys show it: darker where the keys are dark, so that they sit back behind their icons.
fn darker(t: &Tokens, fill: Color32) -> Color32 {
    let dark = contrast_ratio(t.button, Color32::WHITE) > contrast_ratio(t.button, Color32::BLACK);
    if dark { shade(fill, -0.25) } else { fill }
}

/// The face of a key that is off.
pub(super) fn off_fill(t: &Tokens, hovered: bool) -> Color32 {
    darker(t, if hovered { t.button_hi } else { t.button })
}

/// The face of a lit key.
pub(super) fn lit_fill(t: &Tokens) -> Color32 {
    darker(t, t.accent)
}

/// White, or black where that reads better on the lit face. A see-through accent shows what is behind the key: the
/// toolbar's backdrop, or the panel where a key is shown on one. The ink is the one that reads worse least over both.
pub(super) fn lit_ink(t: &Tokens) -> Color32 {
    let fill = lit_fill(t);
    let worst = |ink: Color32| {
        [t.panel_bg, t.toolbar_bg].map(|behind| contrast_ratio(ink, composite(fill, behind))).into_iter().fold(f32::INFINITY, f32::min)
    };
    if worst(Color32::WHITE) >= worst(Color32::BLACK) { Color32::WHITE } else { Color32::BLACK }
}

/// How round the ends of a row of large keys are, and of a row of small ones.
pub(super) const LARGE_CORNER: u8 = 4;
pub(super) const SMALL_CORNER: u8 = 3;

/// The corners of key `i` of `n` joined ones: only the ends of the row are round.
pub(super) fn joined(radius: u8, i: usize, n: usize) -> CornerRadius {
    let (left, right) = (if i == 0 { radius } else { 0 }, if i + 1 == n { radius } else { 0 });
    CornerRadius { nw: left, sw: left, ne: right, se: right }
}

/// A key's face in `fill` with a lit top edge, which goes out while it is pressed. The caller shows the focus.
pub(super) fn face(p: &Painter, r: Rect, resp: &Response, fill: Color32, corners: CornerRadius) {
    raised(p, r, resp, fill, corners, Tokens::current().button_border);
}

/// The light on the top edge of a key.
const LIGHT: Color32 = Color32::from_rgba_premultiplied(44, 44, 44, 44);

/// The light from above on a key's face.
fn fade(p: &Painter, r: Rect, corners: CornerRadius) {
    rounded_vgradient(p, r, corners, Color32::from_white_alpha(16), Color32::from_black_alpha(16));
}

/// The face of the frame around the Smart Tool's keys, whose top corners are round.
pub(super) fn frame_face(p: &Painter, r: Rect, resp: &Response, fill: Color32) {
    face(p, r, resp, fill, CornerRadius { nw: LARGE_CORNER, ne: LARGE_CORNER, sw: 0, se: 0 });
}

/// The face of a green key. The caller shows the focus.
pub(super) fn green_face(p: &Painter, r: Rect, resp: &Response, fill: Color32, corners: CornerRadius) {
    raised(p, r, resp, fill, corners, Tokens::current().group_border);
}

/// Apply a readout palette while keeping the interaction states distinct at either brightness limit.
pub(super) fn palette_face(
    p: &Painter,
    r: Rect,
    resp: &Response,
    corners: CornerRadius,
    (ink, fill): (Color32, Color32),
    (selected, palette): (bool, crate::look::DisplayPalette),
) -> Color32 {
    if palette == crate::look::DisplayPalette::default() {
        green_face(p, r, resp, fill, corners);
        return ink;
    }
    let fill = palette.color(fill);
    let toward = if crate::theme::contrast_ratio(Color32::BLACK, fill) >= crate::theme::contrast_ratio(Color32::WHITE, fill) {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    let shift = if resp.is_pointer_button_down_on() {
        0.24
    } else if resp.hovered() {
        0.12
    } else {
        0.0
    };
    let fill = fill.lerp_to_gamma(toward, shift);
    let ink = palette.ink_on(ink, fill);
    let border = if selected { Stroke::new(2.0, ink) } else { Stroke::new(1.0, Tokens::current().group_border) };
    p.rect(r, corners, fill, border, StrokeKind::Inside);
    ink
}

fn raised(p: &Painter, r: Rect, resp: &Response, fill: Color32, corners: CornerRadius, border: Color32) {
    let pressed = resp.is_pointer_button_down_on();
    let fill = if pressed { shade(fill, PRESSED_SHADE[0]) } else { fill };
    p.rect(r, corners, fill, Stroke::new(1.0, border), StrokeKind::Inside);
    if !pressed {
        let (inner, corners) = (r.shrink(1.0), inside(corners));
        fade(p, inner, corners);
        let light = inner.min.x + f32::from(corners.nw)..=inner.max.x - f32::from(corners.ne);
        p.hline(light, inner.min.y + 0.5, Stroke::new(1.0, LIGHT));
    }
}

/// The place of each key in a joined row of small keys in a counter panel, one point apart, on the row's backdrop in `r`.
pub(super) fn panel_row<const N: usize>(p: &Painter, r: Rect, widths: [f32; N], fill: Color32) -> [Rect; N] {
    p.rect_filled(r, SMALL_CORNER, fill);
    let mut x = r.min.x;
    widths.map(|w| {
        x += 1.0 + w;
        Rect::from_min_max(egui::pos2(x - w, r.min.y + 1.0), egui::pos2(x, r.max.y - 1.0))
    })
}

/// The face of a key of a [`panel_row`], and its focus. `[face, ink]` are its colours. Returns the ink.
pub(crate) fn panel_face(p: &Painter, r: Rect, resp: &Response, corners: CornerRadius, [base, ink]: [Color32; 2]) -> Color32 {
    let fill = if resp.is_pointer_button_down_on() {
        shade(base, PRESSED_SHADE[0])
    } else if resp.hovered() {
        shade(base, 0.06)
    } else {
        base
    };
    let corners = inside(corners);
    p.rect_filled(r, corners, fill);
    let light = r.min.x + f32::from(corners.nw)..=r.max.x - f32::from(corners.ne);
    p.hline(light, r.min.y + 0.5, Stroke::new(1.0, Color32::from_white_alpha(20)));
    show_focus_round(p, r, corners, resp);
    if fill == base { ink } else { crate::waveform_appearance::ensure_contrast(ink, fill) }
}

/// What a key of a [`panel_row`] says.
pub(crate) fn panel_text(p: &Painter, r: Rect, text: &str, ink: Color32) {
    centred(p, r, text, 11.2, ink);
}

/// `text` in the middle of the key `r`.
fn centred(p: &Painter, r: Rect, text: &str, size: f32, ink: Color32) {
    let galley = word(p, text, bold, size, r.width() - 3.0, ink);
    p.galley(Align2::CENTER_CENTER.anchor_size(r.center(), galley.size()).min, galley, ink);
}

/// `text` in `size` points of `font`, or smaller where a long word of another language is wider than `room`.
pub(super) fn word(p: &Painter, text: &str, font: fn(f32) -> egui::FontId, size: f32, room: f32, ink: Color32) -> std::sync::Arc<egui::Galley> {
    let galley = p.layout_no_wrap(text.to_owned(), font(size), ink);
    let fits = room / galley.size().x.max(1.0);
    if fits < 1.0 { p.layout_no_wrap(text.to_owned(), font((size * fits).max(1.0)), ink) } else { galley }
}

/// The icon of a key's craft-ui button: none, as the toolbar paints the key.
struct Unpainted;

impl MemoProps for Unpainted {
    fn key(&self, _: &mut MemoKey) {}
}

impl Glyph for Unpainted {
    fn paint(&self, _: &Painter, _: &UiTokens, _: Rect, _: Color32, _: bool) {}
}

/// Shows the toolbar's `body` with the buttons of [`button`] clear while they are on, so that nothing of craft-ui's own
/// look shows through a see-through accent.
pub(super) fn scope<R>(ui: &mut Ui, body: impl FnOnce(&mut Ui) -> R) -> R {
    let clear = |env: &mut craft_ui::runtime::env::Overrides| {
        env.values.set(ActiveLook::Bare);
    };
    with_env(ui, clear, body)
}

/// The craft-ui button of a key. `name` is also its tooltip, unless it is given one. Paint the key's face over it.
pub(crate) fn button(id: Id, name: &str) -> IconButton<'static> {
    IconButton::new(IconSpec::glyph(&Unpainted)).id(id).label(name.to_owned())
}

/// A key with an icon, blue while `on`; `None` for a key that runs an action and has no pressed state. `tip` is also its
/// name.
pub(super) fn icon_key(ui: &mut Ui, size: Vec2, icon: &str, on: impl Into<Option<bool>>, tip: &str, corners: CornerRadius) -> ButtonOutput {
    // How much of the key's height the icon's square takes: the solid arrows of the transport fill less of theirs.
    let share = match icon {
        "rtz" | "rewind" | "ffwd" | "end" => 0.84,
        "zoom_toggle" => 0.6,
        _ => 0.72,
    };
    key(ui, size, on.into(), crate::localization::text(tip), None, corners, |p, r, ink| {
        icons::draw(p, Rect::from_center_size(r.center(), Vec2::splat(r.size().min_elem() * share)), icon, ink);
    })
}

/// A key with a short text, blue while `on`. `tip` is also its name.
pub(super) fn text_key(ui: &mut Ui, size: Vec2, text: &str, on: bool, tip: &str, corners: CornerRadius) -> ButtonOutput {
    key(ui, size, Some(on), crate::localization::text(tip), None, corners, |p, r, ink| paint_text(p, r, text, ink))
}

/// A key with a short text that runs an action, named `name`: for keys that share the tooltip `tip`.
pub(super) fn preset_key(ui: &mut Ui, size: Vec2, text: &str, name: &str, tip: &str, corners: CornerRadius) -> ButtonOutput {
    key(ui, size, None, name, Some(crate::localization::text(tip)), corners, |p, r, ink| paint_text(p, r, text, ink))
}

pub(super) fn paint_text(p: &Painter, r: Rect, text: &str, ink: Color32) {
    p.text(r.center(), Align2::CENTER_CENTER, text, bold(11.5), ink);
}

fn key(
    ui: &mut Ui,
    size: Vec2,
    on: Option<bool>,
    name: &str,
    tooltip: Option<&str>,
    corners: CornerRadius,
    paint: impl FnOnce(&Painter, Rect, Color32),
) -> ButtonOutput {
    let (id, r) = ui.allocate_space(size);
    let mut button = button(id, name);
    // craft-ui reports any selected value, `false` too, as a pressed state: give one only to a key that has it.
    if let Some(on) = on {
        button = button.selected(on);
    }
    if let Some(tooltip) = tooltip {
        button = button.tooltip(tooltip.to_owned());
    }
    let resp = button.show_at(ui, r);
    let t = Tokens::current();
    let (fill, ink) = if on == Some(true) { (lit_fill(&t), lit_ink(&t)) } else { (off_fill(&t, resp.hovered()), t.text) };
    face(ui.painter(), r, &resp, fill, corners);
    paint(ui.painter(), r, ink);
    show_focus_round(ui.painter(), r, corners, &resp);
    resp
}

/// Shows `button` at `hit` while clearing any shapes craft-ui paints for it on this layer (such as its focus ring or
/// hover fill over an enlarged hit area), because the toolbar paints the key face and focus ring itself.
pub(super) fn show_unpainted(ui: &mut Ui, button: IconButton<'_>, hit: Rect) -> ButtonOutput {
    let layer = ui.painter().layer_id();
    let from = ui.ctx().graphics(|g| g.get(layer).map_or(0, |l| l.next_idx().0));
    let resp = button.show_at(ui, hit);
    let to = ui.ctx().graphics(|g| g.get(layer).map_or(0, |l| l.next_idx().0));
    for i in from..to {
        ui.painter().set(egui::layers::ShapeIdx(i), egui::Shape::Noop);
    }
    resp
}

/// The green key of a readout, showing its name at `r`. `button` is its craft-ui button.
pub(super) fn readout_key(
    ui: &mut Ui,
    button: IconButton<'_>,
    r: Rect,
    name: &str,
    (on, palette): (bool, crate::look::DisplayPalette),
) -> ButtonOutput {
    let resp = show_unpainted(ui, button.selected(on), r);
    let t = Tokens::current();
    let (fill, ink) = if on { (t.mode_on, t.mode_on_text) } else { (t.counter_off, t.mode_off_text) };
    let ink = palette_face(ui.painter(), r, &resp, SMALL_CORNER.into(), (ink, fill), (on, palette));
    centred(ui.painter(), r, name, 12.0, ink);
    show_focus_round(ui.painter(), r, SMALL_CORNER.into(), &resp);
    resp
}

/// Result of a toolbar zoom key that supports both discrete clicks and continuous pointer drag.
pub(super) struct ZoomKey {
    pub(super) button: ButtonOutput,
    pub(super) clicked: bool,
    pub(super) drag_px: f32,
}

#[derive(Clone, Copy, Default)]
struct ZoomDrag {
    last_pos: Option<egui::Pos2>,
    accum: f32,
    active: bool,
}

/// Points of pointer travel along the zoom axis before a press becomes a continuous drag.
const ZOOM_DRAG_THRESHOLD: f32 = 4.0;

/// Tracks a pointer drag along one axis on a craft-ui toolbar button (`horizontal`: +x zooms in;
/// vertical: -y zooms in) without calling `Response::interact` (arena members own no egui widget).
/// Returns `(clicked_without_drag, drag_delta_px, is_dragging)`.
fn zoom_drag(ui: &Ui, resp: &Response, horizontal: bool) -> (bool, f32, bool) {
    if ui.is_sizing_pass() {
        return (false, 0.0, false);
    }
    let key = resp.id.with("zoom_drag");
    let mut state = ui.data(|d| d.get_temp::<ZoomDrag>(key)).unwrap_or_default();
    let (primary_down, primary_released, alt, pos) =
        ui.input(|i| (i.pointer.primary_down(), i.pointer.primary_released(), i.modifiers.alt, i.pointer.latest_pos()));
    let had_pos = state.last_pos.is_some();
    let apply_move = |state: &mut ZoomDrag, pos: egui::Pos2| -> f32 {
        let mut delta = 0.0;
        if let Some(prev) = state.last_pos
            && !alt
        {
            let move_vec = pos - prev;
            let step = if horizontal { move_vec.x } else { -move_vec.y };
            delta = if state.active {
                step
            } else {
                state.accum += step;
                if state.accum.abs() >= ZOOM_DRAG_THRESHOLD {
                    state.active = true;
                    let excess = state.accum - state.accum.signum() * ZOOM_DRAG_THRESHOLD;
                    state.accum = 0.0;
                    excess
                } else {
                    0.0
                }
            };
        }
        state.last_pos = Some(pos);
        delta
    };
    if resp.is_pointer_button_down_on() && primary_down {
        let delta = pos.map_or(0.0, |p| apply_move(&mut state, p));
        if state.active {
            ui.ctx().set_cursor_icon(if horizontal { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::ResizeVertical });
        }
        ui.data_mut(|d| d.insert_temp(key, state));
        (false, delta, state.active)
    } else {
        let delta = if primary_released && had_pos { pos.map_or(0.0, |p| apply_move(&mut state, p)) } else { 0.0 };
        let was_drag = state.active;
        if state.active || state.accum != 0.0 || state.last_pos.is_some() {
            ui.data_mut(|d| d.remove_temp::<ZoomDrag>(key));
        }
        (resp.clicked() && !was_drag, delta, false)
    }
}

/// A horizontal zoom arrow key supporting both clicks and horizontal drag-to-zoom.
pub(super) fn horizontal_zoom_key(ui: &mut Ui, size: Vec2, icon: &str, corners: CornerRadius, (label, tooltip): (&str, &str)) -> ZoomKey {
    let (id, r) = ui.allocate_space(size);
    let resp = show_unpainted(ui, button(id, label).tooltip(tooltip.to_owned()), r);
    let (clicked, drag_px, dragging) = zoom_drag(ui, &resp.response, true);
    let t = Tokens::current();
    let p = ui.painter();
    if resp.is_pointer_button_down_on() || dragging {
        p.rect(r, corners, shade(off_fill(&t, false), PRESSED_SHADE[0]), Stroke::new(1.0, t.button_border), StrokeKind::Inside);
    } else {
        face(p, r, &resp, off_fill(&t, resp.hovered()), corners);
    }
    icons::draw(p, Rect::from_center_size(r.center(), Vec2::splat(r.size().min_elem() * 0.84)), icon, t.text);
    show_focus_round(p, r, corners, &resp);
    ZoomKey { button: resp, clicked, drag_px }
}

/// A joined vertical rocker key with two distinct accessible buttons (top half `up`, bottom half `down`),
/// solid triangles above and below a centred `glyph`, seamless outer framing, and vertical drag-to-zoom.
/// Each tuple is `(label, tooltip)`.
pub(super) fn vertical_rocker(ui: &mut Ui, size: Vec2, glyph: icons::ZoomGlyph, up: (&str, &str), down: (&str, &str)) -> [ZoomKey; 2] {
    let (id, r) = ui.allocate_space(size);
    let mid_y = r.center().y;
    let top_r = Rect::from_min_max(r.min, egui::pos2(r.max.x, mid_y));
    let bot_r = Rect::from_min_max(egui::pos2(r.min.x, mid_y), r.max);
    let top = show_unpainted(ui, button(id.with("up"), up.0).tooltip(up.1.to_owned()), top_r);
    let bot = show_unpainted(ui, button(id.with("down"), down.0).tooltip(down.1.to_owned()), bot_r);
    let (top_clicked, top_drag, top_dragging) = zoom_drag(ui, &top.response, false);
    let (bot_clicked, bot_drag, bot_dragging) = zoom_drag(ui, &bot.response, false);
    let t = Tokens::current();
    let base = off_fill(&t, false);
    let hover = off_fill(&t, true);
    let p = ui.painter();
    p.rect_filled(r, 0.0, base);
    let inner = r.shrink(1.0);
    let top_inner = Rect::from_min_max(inner.min, egui::pos2(inner.max.x, mid_y));
    let bot_inner = Rect::from_min_max(egui::pos2(inner.min.x, mid_y), inner.max);
    if top.is_pointer_button_down_on() || top_dragging {
        p.rect_filled(top_inner, 0.0, shade(base, PRESSED_SHADE[0]));
    } else {
        if top.hovered() {
            p.rect_filled(top_inner, 0.0, hover);
        }
        vgradient(p, top_inner, Color32::from_white_alpha(16), Color32::TRANSPARENT);
        p.hline(inner.x_range(), inner.min.y + 0.5, Stroke::new(1.0, LIGHT));
    }
    if bot.is_pointer_button_down_on() || bot_dragging {
        p.rect_filled(bot_inner, 0.0, shade(base, PRESSED_SHADE[0]));
    } else {
        if bot.hovered() {
            p.rect_filled(bot_inner, 0.0, hover);
        }
        vgradient(p, bot_inner, Color32::TRANSPARENT, Color32::from_black_alpha(16));
    }
    p.rect_stroke(r, 0.0, Stroke::new(1.0, t.button_border), StrokeKind::Inside);
    let cx = r.center().x;
    p.add(egui::Shape::convex_polygon(
        vec![egui::pos2(cx, inner.min.y + 2.0), egui::pos2(cx + 3.5, inner.min.y + 6.0), egui::pos2(cx - 3.5, inner.min.y + 6.0)],
        t.text,
        Stroke::NONE,
    ));
    p.add(egui::Shape::convex_polygon(
        vec![egui::pos2(cx - 3.5, inner.max.y - 6.0), egui::pos2(cx + 3.5, inner.max.y - 6.0), egui::pos2(cx, inner.max.y - 2.0)],
        t.text,
        Stroke::NONE,
    ));
    icons::draw_zoom_glyph(p, Rect::from_center_size(r.center(), Vec2::new(inner.width() - 4.0, 13.0)), glyph, t.text);
    show_focus(p, top_r, &top);
    show_focus(p, bot_r, &bot);
    [ZoomKey { button: top, clicked: top_clicked, drag_px: top_drag }, ZoomKey { button: bot, clicked: bot_clicked, drag_px: bot_drag }]
}
