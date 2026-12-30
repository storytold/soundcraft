//! How the Edit toolbar's own keys look: square, and darker than the raised keys of the other windows. The grey and blue
//! ones have a lit top edge; the green ones of the readouts and edit modes are solid.
//!
//! Each key is craft-ui's icon button, which has the presses, the keyboard, the tooltip and the accessible name. The
//! toolbar paints the key over it: craft-ui's buttons can't be given a face of an app's own yet (craft-libs #7440).

use crate::icons;
use crate::theme::{Tokens, bold, composite, contrast_ratio};
use crate::widgets::{PRESSED_SHADE, shade, show_focus, vgradient};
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
fn lit_ink(t: &Tokens) -> Color32 {
    let fill = lit_fill(t);
    let worst = |ink: Color32| {
        [t.panel_bg, t.toolbar_bg].map(|behind| contrast_ratio(ink, composite(fill, behind))).into_iter().fold(f32::INFINITY, f32::min)
    };
    if worst(Color32::WHITE) >= worst(Color32::BLACK) { Color32::WHITE } else { Color32::BLACK }
}

/// A key's face in `fill` with a lit top edge, which goes out while it is pressed. The caller shows the focus.
pub(super) fn face(p: &Painter, r: Rect, resp: &Response, fill: Color32) {
    flat(p, r, resp, fill, Tokens::current().button_border);
    if !resp.is_pointer_button_down_on() {
        let inner = r.shrink(1.0);
        fade(p, inner);
        p.hline(inner.x_range(), inner.min.y + 0.5, Stroke::new(1.0, LIGHT));
    }
}

/// The light on the top edge of a key.
const LIGHT: Color32 = Color32::from_rgba_premultiplied(44, 44, 44, 44);

/// The light from above on a key's face.
fn fade(p: &Painter, r: Rect) {
    vgradient(p, r, Color32::from_white_alpha(16), Color32::from_black_alpha(16));
}

/// The look of [`face`] for the frame around the Smart Tool's keys, whose top corners are round: the light follows them.
pub(super) fn frame_face(p: &Painter, r: Rect, resp: &Response, fill: Color32) {
    let top = |radius| CornerRadius { nw: radius, ne: radius, sw: 0, se: 0 };
    let border = Stroke::new(1.0, Tokens::current().button_border);
    let inner = r.shrink(1.0);
    if resp.is_pointer_button_down_on() {
        p.rect_filled(r, top(3), shade(fill, PRESSED_SHADE[0]));
    } else {
        p.rect_filled(r, top(3), fill);
        p.rect_filled(inner, top(2), LIGHT);
        p.rect_filled(Rect::from_min_max(inner.min + Vec2::new(0.0, 1.0), inner.max), top(2), fill);
        fade(p, inner);
    }
    p.rect_stroke(r, top(3), border, StrokeKind::Inside);
}

/// The solid face of a green key. The caller shows the focus.
pub(super) fn solid_face(p: &Painter, r: Rect, resp: &Response, fill: Color32) {
    flat(p, r, resp, fill, Tokens::current().group_border);
}

fn flat(p: &Painter, r: Rect, resp: &Response, fill: Color32, border: Color32) {
    let fill = if resp.is_pointer_button_down_on() { shade(fill, PRESSED_SHADE[0]) } else { fill };
    p.rect(r, 0.0, fill, Stroke::new(1.0, border), StrokeKind::Inside);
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
pub(super) fn icon_key(ui: &mut Ui, size: Vec2, icon: &str, on: impl Into<Option<bool>>, tip: &str) -> ButtonOutput {
    key(ui, size, on.into(), crate::localization::text(tip), None, |p, r, ink| {
        icons::draw(p, Rect::from_center_size(r.center(), Vec2::splat(r.size().min_elem() * 0.84)), icon, ink);
    })
}

/// A key with a short text, blue while `on`. `tip` is also its name.
pub(super) fn text_key(ui: &mut Ui, size: Vec2, text: &str, on: bool, tip: &str) -> ButtonOutput {
    key(ui, size, Some(on), crate::localization::text(tip), None, |p, r, ink| paint_text(p, r, text, ink))
}

/// A key with a short text that runs an action, named `name`: for keys that share the tooltip `tip`.
pub(super) fn preset_key(ui: &mut Ui, size: Vec2, text: &str, name: &str, tip: &str) -> ButtonOutput {
    key(ui, size, None, name, Some(crate::localization::text(tip)), |p, r, ink| paint_text(p, r, text, ink))
}

fn paint_text(p: &Painter, r: Rect, text: &str, ink: Color32) {
    p.text(r.center(), Align2::CENTER_CENTER, text, bold(11.5), ink);
}

fn key(ui: &mut Ui, size: Vec2, on: Option<bool>, name: &str, tooltip: Option<&str>, paint: impl FnOnce(&Painter, Rect, Color32)) -> ButtonOutput {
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
    face(ui.painter(), r, &resp, fill);
    paint(ui.painter(), r, ink);
    show_focus(ui.painter(), r, &resp);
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

/// The green key of a readout, showing its name in `size` points at `r`. `button` is its craft-ui button, which takes the
/// presses in `hit`.
pub(crate) fn readout_key(
    ui: &mut Ui,
    button: IconButton<'_>,
    hit: Rect,
    r: Rect,
    name: &str,
    size: f32,
    (on, palette): (bool, crate::look::DisplayPalette),
) -> ButtonOutput {
    let resp = show_unpainted(ui, button.selected(on), hit);
    let t = Tokens::current();
    let (ink, fill) = if on { palette.pair(t.mode_on_text, t.mode_on) } else { palette.pair(t.mode_off_text, t.counter_off) };
    solid_face(ui.painter(), r, &resp, fill);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, name, bold(size), ink);
    show_focus(ui.painter(), r, &resp);
    resp
}
