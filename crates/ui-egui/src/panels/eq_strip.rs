//! EQ 1-Band's controls below its graph: a strip like one band of the EQ 7-Band, with a key per filter type, over the
//! level out. Every control edits its parameter as a row of the parameter list does.

use egui::epaint::CubicBezierShape;
use egui::{Align2, Color32, CornerRadius, Painter, Pos2, Rect, Sense, Shape, Stroke, Vec2, pos2, vec2};
use soundcraft_dsp::{EqBand, ParamInfo, PluginInfo, PluginView};

use super::plugin_controls::{Panel, Values};
use super::plugins::ParamAt;
use super::{SoundApp, Tokens, Ui, bold};
use crate::localization::text;
use crate::skin::{self, Skin};
use crate::widgets::focus_ring;

/// The plugin whose window has these controls in place of the parameter list.
pub(super) const PLUGIN: &str = "eq_1band";
/// The window that shows all of it: two rows of buttons, the graph and the panels.
pub(super) const WINDOW: Vec2 = vec2(206.0, 566.0);
/// The least and most height of the graph, which takes what the window has over the panels.
const GRAPH: std::ops::RangeInclusive<f32> = 108.0..=520.0;
/// The one of the bands' colours that this band has: the middle one's.
pub(super) const COLOR: usize = 3;

const WIDTH: f32 = 192.0;
const BAND: f32 = 272.0;
const OUTPUT: f32 = 62.0;
const GAP: f32 = 6.0;
const HEIGHT: f32 = BAND + GAP + OUTPUT;
const HEADER: f32 = 25.0;
const KEY: f32 = 26.0;

/// The curve on a filter type's key, round the key's middle: it starts level from the first number where there is one,
/// bends through the points (each bend is two handles and an end) and goes on level to the last number.
struct Curve(Option<f32>, &'static [[f32; 2]], Option<f32>);

/// One for each choice of the type.
const CURVES: [Curve; 7] = [
    Curve(Some(-8.6), &[[-4.7, 4.2], [-1.6, 4.2], [-2.3, -5.2], [0.0, -5.2], [2.3, -5.2], [1.6, 4.2], [4.7, 4.2]], Some(8.6)),
    Curve(Some(-8.6), &[[-3.9, -4.2], [0.0, -4.2], [0.0, 4.2], [3.9, 4.2]], Some(8.6)),
    Curve(Some(-8.6), &[[-3.9, 4.2], [0.0, 4.2], [0.0, -4.2], [3.9, -4.2]], Some(8.6)),
    Curve(None, &[[-7.0, 6.3], [-4.7, -1.0], [-3.1, -3.1], [0.8, -3.1]], Some(8.6)),
    Curve(Some(-8.6), &[[-0.8, -3.1], [3.1, -3.1], [4.7, -1.0], [7.0, 6.3]], None),
    Curve(Some(-8.6), &[[-3.1, -4.2], [-0.8, -4.2], [-0.8, 5.2], [0.0, 5.2], [0.8, 5.2], [0.8, -4.2], [3.1, -4.2]], Some(8.6)),
    Curve(None, &[[-7.0, 6.3], [-3.9, 4.2], [-3.1, -4.2], [0.0, -4.2], [3.1, -4.2], [3.9, 4.2], [7.0, 6.3]], None),
];

impl Curve {
    fn paint(&self, p: &Painter, middle: Pos2, stroke: Stroke) {
        let Self(from, bends, to) = self;
        let at = |[x, y]: [f32; 2]| middle + vec2(x, y);
        let (Some(first), Some(last)) = (bends.first(), bends.last()) else { return };
        let mut line: Vec<Pos2> = from.iter().map(|x| at([*x, first[1]])).collect();
        line.push(at(*first));
        for bend in bends.windows(4).step_by(3) {
            if let [a, b, c, d] = *bend {
                let curve = CubicBezierShape::from_points_stroke([a, b, c, d].map(at), false, Color32::TRANSPARENT, Stroke::NONE);
                line.extend((1..=8u8).map(|i| curve.sample(f32::from(i) / 8.0)));
            }
        }
        line.extend(to.iter().map(|x| at([*x, last[1]])));
        p.add(Shape::line(line, stroke));
    }
}

/// Whether the window of the plugin at `at` shows these controls.
pub(super) fn shows(at: &ParamAt<'_>) -> bool {
    !at.instrument && at.plugin == PLUGIN
}

/// The graph's height in a window with `room` points left for it and the panels.
pub(super) fn graph_height(ui: &Ui, room: f32) -> f32 {
    (room - HEIGHT - 4.0 - 3.0 * ui.spacing().item_spacing.y).clamp(*GRAPH.start(), *GRAPH.end())
}

/// The panels of the equalizer at `at`.
pub(super) fn eq_strip(app: &mut SoundApp, ui: &mut Ui, at: &ParamAt<'_>, info: &'static PluginInfo, params: &Values, skin: Option<&Skin>) {
    let Some(PluginView::Eq(view)) = info.view() else { return };
    let Some(band) = view.bands.first() else { return };
    egui::ScrollArea::both().show(ui, |ui| {
        let (all, _) = ui.allocate_exact_size(vec2(WIDTH, HEIGHT), Sense::hover());
        let upper = all.with_max_y(all.top() + BAND);
        let lower = all.with_min_y(all.bottom() - OUTPUT);
        let t = Tokens::current();
        if let Some(skin) = skin {
            let p = ui.painter();
            skin.face(p, upper, Some(t.eq_bands[COLOR]));
            skin.face(p, lower, None);
            let y = lower.top() - GAP / 2.0;
            skin.groove(p, pos2(all.left() + 8.0, y), pos2(all.right() - 8.0, y));
            skin.wear(p, skin::Window::SingleBand, all);
            skin.screws(p, all);
        }
        let mut panel = Panel { app, at, info, params, rect: upper, color: t.eq_bands[COLOR], lit: true, skin, left: false, instead: None };
        panel.single_band(ui, band);
        (panel.rect, panel.color) = (lower, t.text);
        panel.output(ui);
    });
}

impl Panel<'_> {
    fn single_band(&mut self, ui: &mut Ui, band: &EqBand) {
        self.face(ui);
        let w = self.rect.width();
        if let Some(kind) = self.info.param("type") {
            self.type_header(ui, text(band.label), kind);
            self.curve_keys(ui, kind, self.spot(0.0, 46.0));
        }
        // Gain does nothing in a filter without one: its knob is grey then, and its name says so.
        let values: Vec<(&str, f32)> = self.params.iter().map(|(id, v)| (id.as_str(), *v)).collect();
        if let Some(gain) = band.gain.and_then(|id| self.info.param(id)) {
            self.lit = band.has_gain(self.info, &values);
            let name = if self.lit { text(gain.name).to_owned() } else { format!("{}, {}", text(gain.name), text("not used by this type")) };
            let field = Rect::from_center_size(self.spot(0.0, 169.0), vec2(80.0, 20.0));
            self.knob_of(ui, (gain, &name), self.spot(0.0, 106.0), 25.0, |k| k.cap().ticks(), field);
            self.lit = true;
            self.caption(ui, self.spot(0.0, 149.0), gain.name, w - 12.0);
        }
        // The stock look keeps its small knobs plain.
        let caps = self.skin.is_some();
        for (id, x, width) in [(Some(band.freq), -46.0, 74.0), (band.q, 46.0, 60.0)] {
            let Some(p) = id.and_then(|id| self.info.param(id)) else { continue };
            let field = Rect::from_center_size(self.spot(x, 255.0), vec2(width, 20.0));
            self.knob(ui, p.id, self.spot(x, 209.0), 13.0, |k| if caps { k.cap() } else { k }, field);
            self.caption(ui, self.spot(x, 235.0), p.name, 84.0);
        }
    }

    /// The band's `name` on its colour, and the chosen type's across from it.
    fn type_header(&self, ui: &Ui, name: &str, kind: &ParamInfo) {
        let t = Tokens::current();
        let bar = Rect::from_min_size(self.rect.min, vec2(self.rect.width(), HEADER)).shrink2(vec2(1.0, 0.0)).with_min_y(self.rect.top() + 1.0);
        let (ink, size, down) = match self.skin {
            // On the faceplate, and on the Flat look's own paint.
            Some(skin) if skin.hardware => (t.text, 13.0, 4.0),
            Some(skin) if skin.flat => (self.color, 14.5, 1.0),
            _ => {
                ui.painter().rect_filled(bar, CornerRadius { nw: 5, ne: 5, sw: 0, se: 0 }, self.color);
                if let Some(skin) = self.skin {
                    skin.sheen(ui.painter(), bar, 4.0);
                }
                (t.text_on(self.color), 12.5, 0.0)
            }
        };
        let chosen = kind.choices.get(self.value(kind.id).round().max(0.0) as usize).map_or("", |choice| text(choice));
        let half = bar.width() / 2.0;
        self.words(ui, (bar.left_center() + vec2(8.0, down), Align2::LEFT_CENTER), name, bold(size), ink, half - 20.0);
        self.words(ui, (bar.right_center() + vec2(-9.0, down), Align2::RIGHT_CENTER), chosen, bold(12.0), ink, half);
    }

    /// The choices of `kind` side by side round `middle`, each a key with its curve.
    fn curve_keys(&mut self, ui: &mut Ui, kind: &ParamInfo, middle: Pos2) {
        let t = Tokens::current();
        let now = self.value(kind.id).round().max(0.0) as usize;
        let row = Rect::from_center_size(middle, vec2(KEY * kind.choices.len() as f32, KEY));
        let (flat, hardware) = (self.skin.is_some_and(|skin| skin.flat), self.skin.is_some_and(|skin| skin.hardware));
        let last = kind.choices.len().saturating_sub(1);
        if !flat {
            ui.painter().rect_filled(row.expand(1.5), 5.0, if hardware { Color32::from_gray(7) } else { t.border });
        }
        let mut picked = None;
        for (i, (choice, curve)) in kind.choices.iter().zip(&CURVES).enumerate() {
            let cell = Rect::from_min_size(row.min + vec2(KEY * i as f32, 0.0), Vec2::splat(KEY));
            let resp = ui.interact(cell, ui.scope_id().with(("curve key", i)), Sense::click());
            let on = i == now;
            let name = format!("{}, {}", text(choice), text(kind.name));
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), on, &name));
            if resp.gained_focus() {
                resp.scroll_to_me(None);
            }
            if resp.clicked() {
                // An Alt-click returns the type to its default, as on the knobs.
                picked = Some(if ui.input(|i| i.modifiers.alt) { kind.default } else { i as f32 });
            }
            let end = |edge: bool| if edge { 4 } else { 1 };
            let corners = CornerRadius { nw: end(i == 0), sw: end(i == 0), ne: end(i == last), se: end(i == last) };
            let face = cell.shrink2(vec2(0.5, 0.0));
            let p = ui.painter();
            let ink = if let Some(skin) = self.skin.filter(|_| hardware) {
                skin.key(p, (face, CornerRadius::same(2)), [on, true], t.text)
            } else {
                let fill = match (on, resp.hovered()) {
                    (true, _) => self.color,
                    (false, true) => t.button_hi,
                    (false, false) if flat => t.panel_bg.lerp_to_gamma(self.color, if crate::theme::is_light() { 0.16 } else { 0.2 }),
                    (false, false) => t.button,
                };
                p.rect_filled(face, corners, fill);
                if let Some(skin) = self.skin {
                    skin.sheen(p, face, 2.0);
                }
                if on { t.text_on(fill) } else { t.text }
            };
            // The chosen key is told by more than its colour: a thicker curve over a line.
            curve.paint(p, cell.center() - vec2(0.0, if on { 2.0 } else { 0.5 }), Stroke::new(if on { 2.2 } else { 1.6 }, ink));
            if on {
                p.hline(cell.center().x - 5.0..=cell.center().x + 5.0, cell.bottom() - 3.7, Stroke::new(1.5, ink));
            }
            if resp.has_focus() {
                focus_ring(p, cell);
            }
            resp.on_hover_text(name);
        }
        if let Some(x) = picked {
            self.set(ui, kind, x);
        }
    }

    /// The level out.
    fn output(&mut self, ui: &mut Ui) {
        let Some(p) = self.info.param("output_gain") else { return };
        self.face(ui);
        let left = self.rect.left() + 14.0;
        self.words(ui, (pos2(left, self.rect.top() + 20.0), Align2::LEFT_CENTER), text(p.name), bold(12.5), Tokens::current().text, 90.0);
        // Without a box round it, the Flat look's value starts under the name.
        let (from, width) = if self.skin.is_some_and(|skin| skin.flat) { (left - 8.0, 56.0) } else { (left, 72.0) };
        let field = Rect::from_min_size(pos2(from, self.rect.top() + 32.0), vec2(width, 20.0));
        self.knob(ui, p.id, self.spot(self.rect.width() / 2.0 - 42.0, 32.0), 15.0, |k| k.ticks(), field);
    }
}
