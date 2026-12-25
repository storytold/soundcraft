//! EQ 7-Band's controls below its graph: a panel per band, low to high from the left, in the colour its circle has on
//! the graph, between the levels in and out. Every control edits its parameter as a row of the parameter list does.

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use soundcraft_dsp::{EqBand, ParamInfo, PluginInfo, PluginView};

use super::plugins::{ParamAt, edit_param};
use super::{SoundApp, Tokens, Ui, bold, regular};
use crate::knob::Knob;
use crate::localization::text;
use crate::widgets::{focus_ring, rounded_vgradient, shade};

/// The plugin whose window has these controls in place of the parameter list.
pub(super) const PLUGIN: &str = "eq_7band";
/// The window that shows all of it: the graph over the panels.
pub(super) const WINDOW: Vec2 = vec2(952.0, 584.0);
/// The least and most height of the graph, which takes what the window has over the panels.
const GRAPH: std::ops::RangeInclusive<f32> = 150.0..=520.0;

const HEIGHT: f32 = 278.0;
const HEADER: f32 = 25.0;
/// Where the row that says what a band is stands, from the panel's top; the knobs start below it.
const KIND: f32 = 42.0;
const BODY: f32 = 28.0;
const GAP: f32 = 6.0;
/// The least widths of the levels' panel, a cut's and a band's.
const LEVELS: f32 = 82.0;
const CUT: f32 = 110.0;
const BAND: f32 = 118.0;

/// Each band's short name in words, beside it.
const NAMES: [&str; 7] = ["Low Cut", "Low", "Low mid", "Mid", "High mid", "High", "High Cut"];

/// The parameter values the window shows.
type Values = std::collections::BTreeMap<String, f32>;

/// Whether the window of the plugin at `at` shows these controls.
pub(super) fn shows(at: &ParamAt<'_>) -> bool {
    !at.instrument && at.plugin == PLUGIN
}

/// The graph's height in a window with `room` points left for it and the panels.
pub(super) fn graph_height(ui: &Ui, room: f32) -> f32 {
    (room - HEIGHT - 4.0 - 3.0 * ui.spacing().item_spacing.y).clamp(*GRAPH.start(), *GRAPH.end())
}

/// The panels of the equalizer at `at`.
pub(super) fn eq_panel(app: &mut SoundApp, ui: &mut Ui, at: &ParamAt<'_>, info: &'static PluginInfo, params: &Values) {
    let Some(PluginView::Eq(view)) = info.view() else { return };
    let width = |band: &EqBand| if band.slope.is_none() { BAND } else { CUT };
    let gaps = GAP * view.bands.len() as f32;
    let least = LEVELS + view.bands.iter().map(width).sum::<f32>();
    let values: Vec<(&str, f32)> = params.iter().map(|(id, v)| (id.as_str(), *v)).collect();
    egui::ScrollArea::both().show(ui, |ui| {
        // A wider window widens every panel alike.
        let wide = ((ui.available_width() - gaps) / least).max(1.0);
        let (all, _) = ui.allocate_exact_size(vec2(least * wide + gaps, HEIGHT), Sense::hover());
        let mut left = all.left();
        let mut next = |width: f32| {
            let rect = Rect::from_min_size(pos2(left, all.top()), vec2(width * wide, HEIGHT));
            left = rect.right() + GAP;
            rect
        };
        let mut panel = Panel { app, at, info, params, rect: next(LEVELS), color: Tokens::current().text_dim, lit: true };
        panel.levels(ui);
        let colors = Tokens::current().eq_bands;
        for (n, band) in view.bands.iter().enumerate() {
            panel.rect = next(width(band));
            panel.color = colors.get(n).copied().unwrap_or(Tokens::current().text_dim);
            panel.lit = band.is_on(info, &values);
            let width = band.width(info, &values);
            panel.band(ui, n, band, width.as_ref());
        }
    });
}

/// One panel being drawn.
struct Panel<'a> {
    app: &'a mut SoundApp,
    at: &'a ParamAt<'a>,
    info: &'static PluginInfo,
    params: &'a Values,
    rect: Rect,
    color: Color32,
    lit: bool,
}

impl Panel<'_> {
    fn value(&self, id: &str) -> f32 {
        self.params.get(id).copied().or_else(|| self.info.param(id).map(|p| p.default)).unwrap_or(0.0)
    }

    /// A point `x` from the panel's middle and `y` below its top.
    fn spot(&self, x: f32, y: f32) -> Pos2 {
        pos2(self.rect.center().x + x, self.rect.top() + y)
    }

    fn face(&self, ui: &Ui) {
        let t = Tokens::current();
        let p = ui.painter();
        p.rect_filled(self.rect, 6.0, shade(t.border, -0.1));
        rounded_vgradient(p, self.rect.shrink(1.0), 5.0, shade(t.panel_bg2, 0.04), t.panel_bg);
        p.hline(self.rect.shrink(6.0).x_range(), self.rect.top() + 1.5, Stroke::new(1.0, t.edge_light));
    }

    /// Words centred at `at`, cut short at `width`.
    fn words(ui: &Ui, at: Pos2, align: Align2, words: &str, font: egui::FontId, color: Color32, width: f32) {
        let mut job = egui::text::LayoutJob::simple_singleline(words.to_owned(), font, color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
        let galley = ui.painter().layout_job(job);
        let rect = align.anchor_size(at, galley.size());
        ui.painter().galley(rect.min, galley, color);
    }

    /// A caption under a knob.
    fn caption(&self, ui: &Ui, at: Pos2, words: &str, width: f32) {
        Self::words(ui, at, Align2::CENTER_CENTER, text(words), regular(11.0), Tokens::current().text, width);
    }

    /// The parameter `id` as `knob` at `at` with its value in the box `field`.
    fn knob(&mut self, ui: &mut Ui, id: &str, at: Pos2, radius: f32, look: impl FnOnce(Knob<'_>) -> Knob<'_>, field: Rect) {
        if let Some(p) = self.info.param(id) {
            self.knob_of(ui, p, at, radius, look, field);
        }
    }

    /// [`Self::knob`] for `p`, whose range may be a part of the parameter's own.
    fn knob_of(&mut self, ui: &mut Ui, p: &ParamInfo, at: Pos2, radius: f32, look: impl FnOnce(Knob<'_>) -> Knob<'_>, field: Rect) {
        // A value past this range counts as its end, and shows as that.
        let v = p.clamp(self.value(p.id));
        let mut x = v;
        let name = text(p.name);
        look(Knob::new(p, name, self.color, radius).lit(self.lit)).show(ui, at, &mut x);
        edit_param(self.app, ui, self.at, p, name, [v, x], Some(Some(field)));
    }

    /// Sets `p`, a switch or a choice, as an undo step of its own; while an automation pass writes, as a part of the pass's.
    fn set(&mut self, ui: &mut Ui, p: &ParamInfo, x: f32) {
        self.end_step(p);
        edit_param(self.app, ui, self.at, p, text(p.name), [self.value(p.id), x], None);
        self.end_step(p);
    }

    /// Ends the undo step that changes of `p` join. A step held by something else goes on.
    fn end_step(&mut self, p: &ParamInfo) {
        let own = format!("param:{}:{}:{}", self.at.tid.0, self.at.slot, p.id);
        if self.app.engine.merge_key() == Some(own.as_str()) {
            self.app.engine.end_merge();
        }
    }

    /// The levels in and out.
    fn levels(&mut self, ui: &mut Ui) {
        self.face(ui);
        let (w, t) = (self.rect.width(), Tokens::current());
        for (id, top) in [("input_gain", 0.0), ("output_gain", HEIGHT / 2.0)] {
            let Some(p) = self.info.param(id) else { continue };
            Self::words(ui, self.spot(8.0 - w / 2.0, top + 17.0), Align2::LEFT_CENTER, text(p.name), bold(12.0), t.text, w - 38.0);
            let field = Rect::from_center_size(self.spot(0.0, top + 115.0), vec2(w - 14.0, 21.0));
            self.color = t.text;
            self.knob(ui, id, self.spot(0.0, top + 65.0), 19.0, |k| k.ticks(), field);
        }
        if let Some(p) = self.info.param("invert") {
            self.invert(ui, p, self.spot(w / 2.0 - 16.0, 17.0));
        }
        let rule = self.rect.shrink(8.0).x_range();
        ui.painter().hline(rule, self.rect.center().y, Stroke::new(1.0, t.border_light));
    }

    /// Band `n`'s panel; `q` is its width, when it has one now.
    fn band(&mut self, ui: &mut Ui, n: usize, band: &EqBand, q: Option<&ParamInfo>) {
        self.face(ui);
        self.header(ui, n, band);
        let w = self.rect.width();
        if let Some(kind) = band.kind.and_then(|id| self.info.param(id)) {
            self.segments(ui, kind, Rect::from_center_size(self.spot(0.0, KIND), vec2(w - 14.0, 20.0)));
        }
        let Some(gain) = band.gain else {
            self.cut(ui, band, q);
            return;
        };
        let field = Rect::from_center_size(self.spot(0.0, BODY + 138.0), vec2(76.0, 21.0));
        self.knob(ui, gain, self.spot(0.0, BODY + 78.0), 28.0, |k| k.cap().ticks(), field);
        self.caption(ui, self.spot(0.0, BODY + 120.0), "Gain", w - 12.0);
        // The frequency takes the wider part: its box holds five digits and the unit.
        let (freq_w, q_w) = (w * 0.56 - 7.0, w * 0.44 - 7.0);
        let (freq_x, q_x) = (5.0 + freq_w / 2.0 - w / 2.0, w / 2.0 - 5.0 - q_w / 2.0);
        for (p, x, width, words) in [(self.info.param(band.freq), freq_x, freq_w, "Freq"), (q, q_x, q_w, "Q")] {
            if let Some(p) = p {
                self.small(ui, p, x, width, words);
            }
        }
    }

    /// The small knob of `p` in the panel's foot, `x` from its middle, with a box `width` wide.
    fn small(&mut self, ui: &mut Ui, p: &ParamInfo, x: f32, width: f32, words: &str) {
        let field = Rect::from_center_size(self.spot(x, BODY + 233.0), vec2(width, 21.0));
        self.knob_of(ui, p, self.spot(x, BODY + 181.0), 13.0, |k| k, field);
        self.caption(ui, self.spot(x, BODY + 211.0), words, width);
    }

    /// The controls of a cut: its frequency and how steep it is, or a notch's width `q`.
    fn cut(&mut self, ui: &mut Ui, band: &EqBand, q: Option<&ParamInfo>) {
        let w = self.rect.width();
        let field = Rect::from_center_size(self.spot(0.0, BODY + 138.0), vec2(80.0, 21.0));
        self.knob(ui, band.freq, self.spot(0.0, BODY + 75.0), 23.0, |k| k.ticks(), field);
        self.caption(ui, self.spot(0.0, BODY + 120.0), "Freq", w - 12.0);
        if let Some(q) = q {
            self.small(ui, q, 0.0, 60.0, "Q");
        } else if let Some(slope) = band.slope.and_then(|id| self.info.param(id)) {
            self.caption(ui, self.spot(0.0, BODY + 172.0), "Slope", w - 12.0);
            self.segments(ui, slope, Rect::from_center_size(self.spot(0.0, BODY + 193.0), vec2(w - 14.0, 22.0)));
            self.caption(ui, self.spot(0.0, BODY + 215.0), "dB/oct", w - 12.0);
        }
    }

    /// The choices of `p` side by side in `row`: words, or a number whose unit stands under the row.
    fn segments(&mut self, ui: &mut Ui, p: &ParamInfo, row: Rect) {
        let t = Tokens::current();
        let now = self.value(p.id).round().max(0.0) as usize;
        let mut picked = None;
        let last = p.choices.len().saturating_sub(1);
        let width = row.width() / p.choices.len().max(1) as f32;
        ui.painter().rect_filled(row.expand(1.0), 4.0, t.border);
        for (i, choice) in p.choices.iter().enumerate() {
            let cell = Rect::from_min_size(row.min + vec2(width * i as f32, 0.0), vec2(width, row.height()));
            let id = ui.scope_id().with(("segment", p.id, i));
            let resp = ui.interact(cell, id, Sense::click());
            let on = i == now;
            // The name starts with what the segment shows.
            let name = format!("{}, {}", text(choice), text(p.name));
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, &name));
            if resp.gained_focus() {
                resp.scroll_to_me(None);
            }
            if resp.clicked() {
                // An Alt-click returns the choice to its default, as on the knobs.
                picked = Some(if ui.input(|i| i.modifiers.alt) { p.default } else { i as f32 });
            }
            let end = |edge: bool| if edge { 3 } else { 0 };
            let corners = CornerRadius { nw: end(i == 0), sw: end(i == 0), ne: end(i == last), se: end(i == last) };
            let fill = match (on, self.lit) {
                (true, true) => self.color,
                (true, false) => t.text_dim,
                _ if resp.hovered() => t.button_hi,
                _ => t.button,
            };
            ui.painter().rect_filled(cell.shrink2(vec2(0.5, 0.0)), corners, fill);
            let number = choice.split(' ').next().filter(|n| n.parse::<u8>().is_ok());
            let ink = t.text_on(fill);
            Self::words(ui, cell.center(), Align2::CENTER_CENTER, number.unwrap_or(text(choice)), regular(11.5), ink, width - 4.0);
            if on {
                // A line under the words: the choice is told by more than its colour.
                let under = cell.center().x - 6.0..=cell.center().x + 6.0;
                ui.painter().hline(under, cell.bottom() - 3.0, Stroke::new(1.5, ink));
            }
            if resp.has_focus() {
                focus_ring(ui.painter(), cell);
            }
            resp.on_hover_text(name);
        }
        if let Some(x) = picked {
            self.set(ui, p, x);
        }
    }

    /// The band's names on its colour, and its switch.
    fn header(&mut self, ui: &mut Ui, n: usize, band: &EqBand) {
        let t = Tokens::current();
        let bar = Rect::from_min_size(self.rect.min, vec2(self.rect.width(), HEADER)).shrink2(vec2(1.0, 0.0)).with_min_y(self.rect.top() + 1.0);
        let fill = if self.lit { self.color } else { t.button };
        let ink = t.text_on(fill);
        ui.painter().rect_filled(bar, CornerRadius { nw: 5, ne: 5, sw: 0, se: 0 }, fill);
        Self::words(ui, bar.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, text(band.label), bold(12.5), ink, 32.0);
        if let Some(name) = NAMES.get(n) {
            // Past the short name, which has two letters on a cut.
            let start = if band.slope.is_some() { 32.0 } else { 41.0 };
            let room = bar.width() - start - 25.0;
            Self::words(ui, bar.left_center() + vec2(start, 0.0), Align2::LEFT_CENTER, text(name), regular(11.0), ink, room);
        }
        if let Some(p) = band.on.and_then(|on| self.info.param(on)) {
            self.power(ui, p, bar.right_center() - vec2(14.0, 0.0));
        }
    }

    /// The switch of the toggle `p` in a round well at `at`, its mark drawn by `mark` in the ink it is given.
    fn switch(&mut self, ui: &mut Ui, p: &ParamInfo, at: Pos2, [well, ink]: [Color32; 2], mark: impl FnOnce(&egui::Painter, Stroke)) {
        let on = self.value(p.id) >= 0.5;
        let id = ui.scope_id().with(("switch", p.id));
        let resp = ui.interact(Rect::from_center_size(at, Vec2::splat(24.0)), id, Sense::click());
        let name = text(p.name);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, name));
        if resp.gained_focus() {
            resp.scroll_to_me(None);
        }
        let t = Tokens::current();
        let painter = ui.painter();
        painter.circle(at, 8.5, if resp.hovered() { shade(well, 0.12) } else { well }, Stroke::new(1.0, shade(t.border, -0.1)));
        mark(painter, Stroke::new(1.6, ink));
        if resp.has_focus() {
            painter.rect_stroke(Rect::from_center_size(at, Vec2::splat(19.0)), 9.5, Stroke::new(1.5, t.text), StrokeKind::Outside);
        }
        if resp.clicked() {
            let x = if ui.input(|i| i.modifiers.alt) {
                p.default
            } else if on {
                0.0
            } else {
                1.0
            };
            self.set(ui, p, x);
        }
        let hint = format!("{name}: {}", text(if on { "On" } else { "Off" }));
        resp.on_hover_text(hint);
    }

    /// The band's switch `p`, a power mark in the band's colour while it is on.
    fn power(&mut self, ui: &mut Ui, p: &ParamInfo, at: Pos2) {
        let t = Tokens::current();
        let ink = if self.lit { self.color } else { t.text_dim };
        self.switch(ui, p, at, [t.panel_bg, ink], |painter, stroke| {
            // Open at the top, where the stem stands.
            let round =
                (0..=20).map(|i| at + 4.4 * Vec2::angled(-std::f32::consts::FRAC_PI_2 + 0.7 + i as f32 / 20.0 * (std::f32::consts::TAU - 1.4)));
            painter.add(egui::Shape::line(round.collect(), stroke));
            painter.line_segment([at - vec2(0.0, 5.4), at - vec2(0.0, 0.6)], stroke);
        });
    }

    /// The switch `p` that turns the signal upside down: a struck circle, on a bright well while it is on.
    fn invert(&mut self, ui: &mut Ui, p: &ParamInfo, at: Pos2) {
        let t = Tokens::current();
        let well = if self.value(p.id) >= 0.5 { t.text } else { t.panel_bg };
        self.switch(ui, p, at, [well, t.text_on(well)], |painter, stroke| {
            painter.circle_stroke(at, 3.6, stroke);
            painter.line_segment([at + vec2(-4.2, 4.2), at + vec2(4.2, -4.2)], stroke);
        });
    }
}
