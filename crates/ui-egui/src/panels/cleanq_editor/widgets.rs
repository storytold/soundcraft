//! The editor's buttons and its slider: drawn in CleanQ's colours, each one a focusable widget with
//! its role, name and state for assistive technology.

use egui::{Align2, Color32, CornerRadius, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};

use crate::theme::{CleanQColours, regular};

/// Which end of a group a button is: its outer corners are rounded.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Edge {
    Alone,
    Left,
    Right,
}

/// A button's look and meaning.
pub(super) struct Btn<'a> {
    label: &'a str,
    /// Its spoken name, when the label alone does not say what it does (it starts with the label).
    name: Option<&'a str>,
    /// What tells it from the editor's other buttons when its name changes as it is pressed (On
    /// and Off), so it keeps the focus.
    key: Option<&'static str>,
    /// Lit: a switch that is on. `None` for a plain button.
    on: Option<bool>,
    warn: bool,
    edge: Edge,
}

impl<'a> Btn<'a> {
    pub(super) fn new(label: &'a str) -> Self {
        Self { label, name: None, key: None, on: None, warn: false, edge: Edge::Alone }
    }
    pub(super) fn on(mut self, on: bool) -> Self {
        self.on = Some(on);
        self
    }
    /// Lit in the warning colour (bypass, polarity), not the accent.
    pub(super) fn warn(mut self) -> Self {
        self.warn = true;
        self
    }
    pub(super) fn edge(mut self, edge: Edge) -> Self {
        self.edge = edge;
        self
    }
    pub(super) fn name(mut self, name: &'a str) -> Self {
        self.name = Some(name);
        self
    }
    pub(super) fn key(mut self, key: &'static str) -> Self {
        self.key = Some(key);
        self
    }
}

/// The width a button needs for `label`, with `pad` either side.
pub(super) fn pref_w(ui: &Ui, label: &str, pad: f32) -> f32 {
    ui.painter().layout_no_wrap(label.to_string(), regular(11.0), Color32::WHITE).size().x + pad
}

fn corners(edge: Edge) -> CornerRadius {
    let r = 5;
    match edge {
        Edge::Alone => CornerRadius::same(r),
        Edge::Left => CornerRadius { nw: r, sw: r, ne: 0, se: 0 },
        Edge::Right => CornerRadius { nw: 0, sw: 0, ne: r, se: r },
    }
}

/// The ink on a button: on the accent when lit, brighter while hovered.
pub(super) fn ink(c: &CleanQColours, resp: &Response, lit: bool) -> Color32 {
    if lit {
        c.on_accent
    } else if resp.hovered() || resp.has_focus() {
        c.text_bright
    } else {
        c.text_dim
    }
}

/// Paints the keyboard focus ring around `r`.
pub(super) fn focus_ring(ui: &Ui, r: Rect, c: &CleanQColours, resp: &Response) {
    if resp.has_focus() {
        ui.painter().rect_stroke(r.expand(2.0), CornerRadius::same(6), Stroke::new(2.0, c.accent), StrokeKind::Outside);
    }
}

/// A button in `r`. Its id comes from its key, else its name, so each is used once per editor.
pub(super) fn button(ui: &mut Ui, r: Rect, c: &CleanQColours, b: Btn) -> Response {
    let name = b.name.unwrap_or(b.label);
    let resp = ui.interact(r, ui.scope_id().with(("cleanq-btn", b.key.unwrap_or(name))), Sense::click());
    let on = b.on.unwrap_or(false);
    resp.widget_info(|| match b.on {
        Some(on) => WidgetInfo::selected(Role::Button, true, on, name),
        None => WidgetInfo::labeled(Role::Button, true, name),
    });
    let lit = if b.warn { c.warn } else { c.accent };
    let fill = if on { lit } else { c.field };
    let edge = if on {
        lit
    } else if resp.hovered() {
        c.border_hover
    } else {
        c.border
    };
    let p = ui.painter();
    p.rect_filled(r, corners(b.edge), fill);
    p.rect_stroke(r, corners(b.edge), Stroke::new(1.0, edge), StrokeKind::Inside);
    if !b.label.is_empty() {
        p.text(r.center(), Align2::CENTER_CENTER, b.label, regular(11.0), ink(c, &resp, on));
    }
    focus_ring(ui, r, c, &resp);
    resp
}

/// What the slider did this frame.
pub(super) struct SliderOut {
    /// The new position (0 to 1) when it moved.
    pub prop: Option<f32>,
    pub started: bool,
    pub ended: bool,
    /// The move is part of a drag (else a key or a reset, each a step of its own).
    pub dragging: bool,
}

/// A horizontal slider at `value` (0 to 1): drag it, double-click it for `default`, or step it with
/// the arrow keys (Shift for fine steps). `text` is the value as read out.
pub(super) fn h_slider(ui: &mut Ui, r: Rect, c: &CleanQColours, name: &str, value: f32, default: f32, text: &str) -> SliderOut {
    let resp = ui.interact(r, ui.scope_id().with(("cleanq-slider", name)), Sense::click_and_drag());
    if resp.has_focus() {
        // The left and right arrows step the slider instead of moving the focus.
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
    }
    resp.widget_info(|| {
        let mut info = WidgetInfo::slider(true, f64::from(value), name);
        info.current_text_value = Some(text.to_string());
        info
    });
    let mut out = SliderOut { prop: None, started: resp.drag_started(), ended: resp.drag_stopped(), dragging: false };
    if resp.dragged()
        && let Some(at) = resp.interact_pointer_pos()
    {
        out.prop = Some(((at.x - r.left()) / r.width().max(1.0)).clamp(0.0, 1.0));
        out.dragging = true;
    } else if resp.double_clicked() {
        out.prop = Some(default);
    } else if resp.has_focus() {
        let (left, right, fine) = ui.input(|i| (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight), i.modifiers.shift));
        let step = if fine { 0.1 / 48.0 } else { 0.5 / 48.0 };
        if left || right {
            out.prop = Some((value + if right { step } else { -step }).clamp(0.0, 1.0));
        }
    }
    let p = ui.painter();
    let track = Rect::from_center_size(r.center(), vec2(r.width(), 4.0));
    p.rect_filled(track, CornerRadius::same(2), c.field);
    p.rect_stroke(track, CornerRadius::same(2), Stroke::new(1.0, c.border), StrokeKind::Outside);
    let shown = out.prop.unwrap_or(value).clamp(0.0, 1.0);
    let x = r.left() + shown * r.width();
    let mid = r.left() + default * r.width();
    p.rect_filled(Rect::from_x_y_ranges(mid.min(x)..=mid.max(x), track.y_range()), CornerRadius::same(2), c.accent);
    p.circle_filled(pos2(x, r.center().y), 5.5, if resp.hovered() || resp.dragged() { c.text_bright } else { c.text_dim });
    focus_ring(ui, r, c, &resp);
    out
}
