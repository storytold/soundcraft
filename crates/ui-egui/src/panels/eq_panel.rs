//! EQ 7-Band's controls below its graph: a panel per band, low to high from the left, in the colour its circle has on
//! the graph, between the levels in and out. Every control edits its parameter as a row of the parameter list does.

use egui::{Align2, CornerRadius, Pos2, Rect, Sense, Vec2, pos2, vec2};
use soundcraft_dsp::{EqBand, ParamInfo, PluginInfo, PluginView};

use super::plugin_controls::{Panel, Values};
use super::plugins::ParamAt;
use super::{SoundApp, Tokens, Ui, bold, regular};
use crate::localization::text;
use crate::skin::{self, Skin};

/// The plugin whose window has these controls in place of the parameter list.
pub(super) const PLUGIN: &str = "eq_7band";
/// The window that shows all of it: the graph over the panels.
pub(super) const WINDOW: Vec2 = vec2(952.0, 584.0);
/// The least and most height of the graph, which takes what the window has over the panels.
const GRAPH: std::ops::RangeInclusive<f32> = 150.0..=520.0;

const HEIGHT: f32 = 280.0;
const HEADER: f32 = 25.0;
/// Where the row that says what a band is stands, from the panel's top.
const KIND: f32 = 43.0;
const GAP: f32 = 6.0;
/// The least widths of the levels' panel, a cut's and a band's.
pub(super) const LEVELS: f32 = 82.0;
const CUT: f32 = 110.0;
const BAND: f32 = 118.0;

/// Each band's short name in words, beside it.
const NAMES: [&str; 7] = ["Low Cut", "Low", "Low mid", "Mid", "High mid", "High", "High Cut"];

/// Whether the window of the plugin at `at` shows these controls.
pub(super) fn shows(at: &ParamAt<'_>) -> bool {
    !at.instrument && at.plugin == PLUGIN
}

/// The graph's height in a window with `room` points left for it and the panels.
pub(super) fn graph_height(ui: &Ui, room: f32) -> f32 {
    (room - HEIGHT - 4.0 - 3.0 * ui.spacing().item_spacing.y).clamp(*GRAPH.start(), *GRAPH.end())
}

/// The panels of the equalizer at `at`.
pub(super) fn eq_panel(app: &mut SoundApp, ui: &mut Ui, at: &ParamAt<'_>, info: &'static PluginInfo, params: &Values, skin: Option<&Skin>) {
    let Some(PluginView::Eq(view)) = info.view() else { return };
    let width = |band: &EqBand| if band.slope.is_none() { BAND } else { CUT };
    let gaps = GAP * view.bands.len() as f32;
    let least = LEVELS + view.bands.iter().map(width).sum::<f32>();
    let values: Vec<(&str, f32)> = params.iter().map(|(id, v)| (id.as_str(), *v)).collect();
    egui::ScrollArea::both().show(ui, |ui| {
        // A wider window widens every panel alike.
        let wide = ((ui.available_width() - gaps) / least).max(1.0);
        let (all, _) = ui.allocate_exact_size(vec2(least * wide + gaps, HEIGHT), Sense::hover());
        if let Some(skin) = skin {
            let p = ui.painter();
            let mut left = all.left();
            let colors = Tokens::current().eq_bands;
            let paints = view.bands.iter().zip(colors).map(|(band, color)| band.is_on(info, &values).then_some(color));
            for (width, paint) in std::iter::once((LEVELS, None)).chain(view.bands.iter().map(width).zip(paints)) {
                let rect = Rect::from_min_size(pos2(left, all.top()), vec2(width * wide, HEIGHT));
                skin.face(p, rect, paint);
                if left > all.left() {
                    let x = left - GAP / 2.0;
                    skin.groove(p, pos2(x, all.top() + 6.0), pos2(x, all.bottom() - 6.0));
                }
                left = rect.right() + GAP;
            }
            skin.wear(p, skin::Window::Equalizer, all);
            skin.screws(p, all);
        }
        let mut left = all.left();
        let mut next = |width: f32| {
            let rect = Rect::from_min_size(pos2(left, all.top()), vec2(width * wide, HEIGHT));
            left = rect.right() + GAP;
            rect
        };
        let mut panel =
            Panel { app, at, info, params, rect: next(LEVELS), color: Tokens::current().text_dim, lit: true, skin, left: false, instead: None };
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

impl Panel<'_> {
    /// The levels in and out.
    pub(super) fn levels(&mut self, ui: &mut Ui) {
        self.face(ui);
        let (w, t) = (self.rect.width(), Tokens::current());
        for (id, top) in [("input_gain", 0.0), ("output_gain", self.rect.height() / 2.0)] {
            let Some(p) = self.info.param(id) else { continue };
            // The switch stands beside the first name.
            let (at, align, room) = if top == 0.0 { (8.0 - w / 2.0, Align2::LEFT_CENTER, w - 38.0) } else { (0.0, Align2::CENTER_CENTER, w - 12.0) };
            self.words(ui, (self.spot(at, top + 16.0), align), text(p.name), bold(12.5), t.text, room);
            let field = Rect::from_center_size(self.spot(0.0, top + 112.0), vec2(w - 16.0, 20.0));
            self.color = t.text;
            self.knob(ui, id, self.spot(0.0, top + 66.0), 18.0, |k| k.ticks(), field);
        }
        if let Some(p) = self.info.param("invert") {
            self.invert(ui, p, self.spot(w / 2.0 - 16.0, 16.0));
        }
    }

    /// Band `n`'s panel; `q` is its width, when it has one now.
    fn band(&mut self, ui: &mut Ui, n: usize, band: &EqBand, q: Option<&ParamInfo>) {
        self.face(ui);
        // Past the short name, which has two letters on a cut.
        let start = if band.slope.is_some() { 32.0 } else { 41.0 };
        self.header(ui, [band.label, NAMES.get(n).copied().unwrap_or_default()], start, band.on.and_then(|on| self.info.param(on)));
        let w = self.rect.width();
        if let Some(kind) = band.kind.and_then(|id| self.info.param(id)) {
            self.segments(ui, kind, Rect::from_center_size(self.spot(0.0, KIND), vec2(w - 14.0, 20.0)));
        }
        let Some(gain) = band.gain else {
            self.cut(ui, band, q);
            return;
        };
        let field = Rect::from_center_size(self.spot(0.0, 163.0), vec2(76.0, 20.0));
        self.knob(ui, gain, self.spot(0.0, 103.0), 22.0, |k| k.cap().ticks(), field);
        self.caption(ui, self.spot(0.0, 143.0), "Gain", w - 12.0);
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
        // The stock look keeps its small knobs plain. A cut's Q has no colour of its own.
        let small_caps = self.skin.is_some() && x != 0.0;
        let field = Rect::from_center_size(self.spot(x, 255.0), vec2(width, 20.0));
        self.knob_of(ui, (p, text(p.name)), self.spot(x, 204.0), 12.0, |k| if small_caps { k.cap() } else { k }, field);
        self.caption(ui, self.spot(x, 233.0), words, width);
    }

    /// The controls of a cut: its frequency and how steep it is, or a notch's width `q`.
    fn cut(&mut self, ui: &mut Ui, band: &EqBand, q: Option<&ParamInfo>) {
        let w = self.rect.width();
        let field = Rect::from_center_size(self.spot(0.0, 163.0), vec2(82.0, 20.0));
        self.knob(ui, band.freq, self.spot(0.0, 101.0), 20.0, |k| k.ticks(), field);
        self.caption(ui, self.spot(0.0, 143.0), "Freq", w - 12.0);
        if let Some(q) = q {
            self.small(ui, q, 0.0, 60.0, "Q");
        } else if let Some(slope) = band.slope.and_then(|id| self.info.param(id)) {
            self.caption(ui, self.spot(0.0, 201.0), "Slope", w - 12.0);
            self.segments(ui, slope, Rect::from_center_size(self.spot(0.0, 224.0), vec2(w - 16.0, 20.0)));
            self.caption(ui, self.spot(0.0, 248.0), "dB/oct", w - 12.0);
        }
    }

    /// A band's names on its colour, the longer one `start` points in, and its switch.
    pub(super) fn header(&mut self, ui: &mut Ui, [short_name, name]: [&str; 2], start: f32, on: Option<&ParamInfo>) {
        let t = Tokens::current();
        let bar = Rect::from_min_size(self.rect.min, vec2(self.rect.width(), HEADER)).shrink2(vec2(1.0, 0.0)).with_min_y(self.rect.top() + 1.0);
        let fill = if self.lit { self.color } else { t.button };
        let ink = t.text_on(fill);
        // On the Hardware look's faceplate the names stand beside the band's lamp.
        let on_plate = self.skin.is_some_and(|skin| skin.hardware);
        let (ink, aside) = if on_plate { (t.text, 18.0) } else { (ink, 0.0) };
        // The Flat look has the names on the panel's own paint.
        let flat = self.skin.is_some_and(|skin| skin.flat);
        let (short, ink) = if flat { (if self.lit { self.color } else { t.text_dim }, t.text) } else { (ink, ink) };
        if !on_plate && !flat {
            ui.painter().rect_filled(bar, CornerRadius { nw: 5, ne: 5, sw: 0, se: 0 }, fill);
            if let Some(skin) = self.skin {
                skin.sheen(ui.painter(), bar, 4.0);
            }
        }
        self.words(
            ui,
            (bar.left_center() + vec2(8.0 + aside, 0.0), Align2::LEFT_CENTER),
            text(short_name),
            bold(if flat { 14.5 } else { 12.5 }),
            short,
            40.0,
        );
        if !name.is_empty() {
            let start = if flat {
                let short = ui.painter().layout_no_wrap(text(short_name).to_owned(), self.font(bold(14.5)), ink);
                11.0 + short.size().x
            } else {
                aside + start
            };
            let room = bar.width()
                - start
                - if on_plate {
                    0.0
                } else if flat {
                    20.0
                } else {
                    25.0
                };
            self.words(
                ui,
                (bar.left_center() + vec2(start, 0.0), Align2::LEFT_CENTER),
                text(name),
                regular(if flat { 9.5 } else { 11.0 }),
                ink,
                room,
            );
        }
        if let Some(p) = on {
            let at = if on_plate { bar.left_center() + vec2(12.0, 0.0) } else { bar.right_center() - vec2(14.0, 0.0) };
            self.power(ui, p, text(p.name), at);
        }
    }

    /// The switch `p` that turns the signal upside down: a struck circle, on a bright well while it is on.
    fn invert(&mut self, ui: &mut Ui, p: &ParamInfo, at: Pos2) {
        let t = Tokens::current();
        let well = if self.value(p.id) >= 0.5 { t.text } else { t.panel_bg };
        self.switch(ui, p, text(p.name), (at, false), [well, t.text_on(well)], |painter, stroke| {
            painter.circle_stroke(at, 3.6, stroke);
            painter.line_segment([at + vec2(-4.2, 4.2), at + vec2(4.2, -4.2)], stroke);
        });
    }
}
