//! A plugin parameter's fader: a cap that slides along a slot, filled from where the value starts.

use crate::knob::control;
use crate::skin::Skin;
use crate::theme::Tokens;
use crate::widgets::{focus_ring, rounded_vgradient, shade};
use egui::{Color32, Painter, Pos2, Rect, Response, Stroke, StrokeKind, Ui, Vec2, vec2};
use soundcraft_dsp::ParamInfo;

/// The cap of a fader that stands upright, across and along the slot.
const CAP: Vec2 = vec2(24.0, 14.0);
/// How much larger it is on each side in the Metal and Hardware looks.
const PICTURED: f32 = 2.0;

/// A fader for the parameter `p`, worked as a [`crate::knob::Knob`] is; a drag moves its cap with the pointer.
#[must_use = "show the fader with `show`"]
pub(crate) struct Fader<'a> {
    p: &'a ParamInfo,
    name: &'a str,
    color: Color32,
    upright: bool,
    /// The steps the marks divide the travel into, and whether they stand on the left and on the right.
    ticks: (u8, [bool; 2]),
    lit: bool,
    skin: Option<&'a Skin>,
}

/// What a fader looks like at one moment: all that its painting needs.
struct Look<'a> {
    /// The two ends of the cap's travel, lowest value first.
    travel: [Pos2; 2],
    /// Where the cap stands and where the fill starts, as shares of the travel.
    at: f32,
    from: f32,
    color: Color32,
    ticks: (u8, [bool; 2]),
    raised: bool,
    skin: Option<&'a Skin>,
}

impl<'a> Fader<'a> {
    /// An upright fader for `p`, named `name` for screen readers, its fill in `color`.
    pub fn new(p: &'a ParamInfo, name: &'a str, color: Color32) -> Self {
        Self { p, name, color, upright: true, ticks: (0, [false; 2]), lit: true, skin: None }
    }

    /// Lying down, its lowest value on the left.
    pub fn level(mut self) -> Self {
        self.upright = false;
        self
    }

    /// Marks that divide the travel into `steps`, on the left and the right of an upright fader as `sides` says.
    pub fn ticks(mut self, steps: u8, sides: [bool; 2]) -> Self {
        self.ticks = (steps, sides);
        self
    }

    /// Whether what the fader sets is switched on. One that isn't lit still moves; its fill has no colour.
    pub fn lit(mut self, lit: bool) -> Self {
        self.lit = lit;
        self
    }

    /// Drawn as `skin` has it.
    pub fn skin(mut self, skin: Option<&'a Skin>) -> Self {
        self.skin = skin;
        self
    }

    /// Shows the fader with its cap's travel `length` long from `start`, its top or left end, moving `value`.
    pub fn show(self, ui: &mut Ui, start: Pos2, length: f32, value: &mut f32) -> Response {
        let end = start + if self.upright { vec2(0.0, length) } else { vec2(length, 0.0) };
        let (travel, drag, cap) =
            if self.upright { ([end, start], vec2(0.0, -1.0 / length), CAP) } else { ([start, end], vec2(1.0 / length, 0.0), vec2(CAP.y, CAP.x)) };
        let rect = Rect::from_two_pos(start, end).expand2(cap / 2.0 + Vec2::splat(2.0));
        let id = ui.scope_id().with(("fader", self.p.id));
        let resp = control(ui, (self.p, self.name), id, rect, drag, value);
        if ui.is_rect_visible(rect) {
            let from = if self.p.min < 0.0 && self.p.max > 0.0 { self.p.to_normalized(0.0) } else { 0.0 };
            let color = if self.lit { self.color } else { Tokens::current().text_dim };
            let raised = resp.hovered() || resp.dragged();
            let look = Look { travel, at: self.p.to_normalized(*value), from, color, ticks: self.ticks, raised, skin: self.skin };
            let cap = Rect::from_center_size(look.spot(look.at), cap);
            look.paint(ui.painter(), cap);
            if resp.has_focus() {
                focus_ring(ui.painter(), cap.expand(if look.pictured().is_some() { PICTURED + 2.0 } else { 2.0 }));
            }
        }
        resp.on_hover_text(self.name)
    }
}

impl<'a> Look<'a> {
    /// The skin, unless it is the one of plain shapes.
    fn pictured(&self) -> Option<&'a Skin> {
        self.skin.filter(|skin| !skin.flat)
    }

    fn spot(&self, share: f32) -> Pos2 {
        self.travel[0].lerp(self.travel[1], share)
    }

    /// The slot, its marks and fill, and the cap in `cap`.
    fn paint(&self, painter: &Painter, cap: Rect) {
        let t = Tokens::current();
        let upright = cap.width() > cap.height();
        let along = |a: Pos2, b: Pos2, thick: f32, over: f32| {
            let grow = if upright { vec2(thick / 2.0, over) } else { vec2(over, thick / 2.0) };
            Rect::from_two_pos(a, b).expand2(grow)
        };
        let (steps, sides) = self.ticks;
        for i in 0..=steps {
            let spot = self.spot(f32::from(i) / f32::from(steps.max(1)));
            // The ends and the middle stand out; none shows through the cap.
            let long = i == 0 || i == steps || 2 * i == steps;
            let [length, width] = if long { [6.0, 1.5] } else { [3.5, 1.0] };
            for (_, sign) in sides.into_iter().zip([-1.0, 1.0]).filter(|(shown, _)| *shown && (spot.y - cap.center().y).abs() >= 10.0) {
                let ends = [spot + vec2(sign * 8.0, 0.0), spot + vec2(sign * (8.0 + length), 0.0)];
                let engraved = self.skin.is_some_and(|skin| skin.hardware);
                painter.line_segment(ends, Stroke::new(width, if engraved { t.text } else { t.text_dim }));
            }
        }
        if let Some(skin) = self.pictured() {
            let lit = along(self.spot(self.from), self.spot(self.at), 3.0, 0.0);
            skin.slot(painter, along(self.travel[0], self.travel[1], 7.0, 5.0), lit, self.color);
            skin.cap(painter, cap.expand(PICTURED), upright, self.raised, self.color);
            return;
        }
        let flat = self.skin.is_some();
        let mark = cap.shrink(if flat { 4.0 } else { 3.0 });
        let mark = if upright { [mark.left_center(), mark.right_center()] } else { [mark.center_top(), mark.center_bottom()] };
        let lift = if self.raised { 0.08 } else { 0.0 };
        if flat {
            let color = crate::skin::soft(self.color);
            painter.rect_filled(along(self.travel[0], self.travel[1], 2.0, 5.0), 1.0, t.knob_ring);
            painter.rect_filled(along(self.spot(self.from), self.spot(self.at), 4.0, 0.0), 0.0, color);
            painter.rect_filled(cap, 3.0, shade(color, lift));
            painter.line_segment(mark, Stroke::new(2.0, t.text_on(color)));
            return;
        }
        painter.rect(along(self.travel[0], self.travel[1], 5.0, 5.0), 3.0, t.slot_bg, Stroke::new(1.0, t.border), StrokeKind::Inside);
        if (self.at - self.from).abs() > 0.004 {
            painter.rect_filled(along(self.spot(self.from), self.spot(self.at), 3.0, 0.0), 1.5, self.color);
        }
        for (grow, alpha) in [(2.0, 26), (1.0, 40)] {
            painter.rect_filled(cap.translate(vec2(0.0, 2.0)).expand(grow), 4.0, Color32::from_black_alpha(alpha));
        }
        painter.rect_filled(cap, 3.0, shade(t.knob_bg, -0.5));
        rounded_vgradient(painter, cap.shrink(1.0), 2.0, shade(t.slot_face[0], lift), shade(t.knob_bg, lift));
        painter.line_segment(mark, Stroke::new(2.0, t.knob_pointer));
    }
}
