//! The window of a dynamics plugin: its levels in and out and its gain reduction beside what it does to them. Each
//! plugin gives the layout its own controls ([`Layout`]); the places and the drawing are the same for all.

use egui::{Align2, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, Vec2, pos2, vec2};
use soundcraft_dsp::PluginInfo;

use super::plugin_controls::{INSET, Panel, Row, Values, level_bar, level_color, level_node, level_text, minus};
use super::plugins::ParamAt;
use super::{SoundApp, Tokens, Ui, bold, mono, regular};
use crate::localization::text;
use crate::skin::{self, Display, Skin};
use crate::widgets::focus_ring;

/// The width the panels need.
const WIDTH: f32 = 780.0;
const GAP: f32 = 6.0;
/// The widths of the levels, the options and the side-chain; the display takes what is left.
const LEVELS: f32 = 150.0;
const OPTIONS: f32 = 150.0;
const SIDE_CHAIN: f32 = 200.0;
/// The height of the panels over the main one.
const TOP: f32 = 190.0;

/// The level at the bottom of the scales, dB.
const FLOOR: f32 = -60.0;
const LEVEL_MARKS: [f32; 9] = [0.0, -6.0, -12.0, -18.0, -24.0, -30.0, -40.0, -50.0, -60.0];

/// What a dynamics plugin puts into the window. Parameters are named by id.
struct Layout {
    plugin: &'static str,
    skin: skin::Window,
    /// The marks of the gain reduction's scale, dB. The last one fills the bar; the number goes on past it.
    reduction: &'static [f32],
    threshold: &'static str,
    options: Options,
    display: Drawing,
    /// Without one the display reaches to the window's edge.
    side_chain: Option<SideChain>,
    title: &'static str,
    /// The main knobs, three in a row.
    knobs: &'static [[Main; 3]],
}

impl Layout {
    fn size(&self) -> Vec2 {
        vec2(WIDTH, if self.knobs.len() > 1 { 422.0 } else { 334.0 })
    }
}

enum Options {
    /// Two knobs, then a switch.
    Knobs([&'static str; 2], &'static str),
    /// Switches, each with the height it stands at.
    Switches(&'static [(&'static str, f32)]),
}

/// A plugin's parameter values by id.
type Value<'a> = &'a dyn Fn(&str) -> f32;

type Change = fn(f32, f32, f32, Value<'_>) -> f32;

/// What the plugin does to the sound, as a drawing.
enum Drawing {
    /// The level a steady sound of a level leaves at, dB.
    Levels {
        out: fn(f32, Value<'_>) -> f32,
        /// What assistive technology hears.
        says: fn(Value<'_>) -> String,
    },
    /// How much each frequency loses: at a frequency, in Hz, while the plugin takes off some dB, at a sample rate.
    Frequencies { change: Change, freq: &'static str, range: &'static str },
}

enum SideChain {
    LowCut(LowCut),
    Filters { listen: &'static str, filters: [KeyFilter; 2] },
}

/// A filter the plugin's key goes through that is either a cut or only the band around its frequency.
struct KeyFilter {
    label: &'static str,
    /// What its switch is called.
    name: &'static str,
    on: &'static str,
    kind: &'static str,
    freq: &'static str,
}

/// A cut that what the plugin listens to goes through.
struct LowCut {
    on: &'static str,
    freq: &'static str,
    label: &'static str,
    /// What the switch is called; it stands beside the panel's title alone.
    switch: &'static str,
    says: &'static str,
}

struct Main {
    id: &'static str,
    /// The band whose colour the knob's cap has, for the ones used most.
    cap: Option<usize>,
    /// The switch that puts this control out of use while it is on.
    unless: Option<&'static str>,
}

const fn plain(id: &'static str) -> Main {
    Main { id, cap: None, unless: None }
}

const fn capped(id: &'static str, band: usize) -> Main {
    Main { id, cap: Some(band), unless: None }
}

/// The colours, by equalizer band, of the threshold everywhere it shows, and of makeup and the de-esser's frequency.
const THRESHOLD: usize = 2;
const GREEN: usize = 3;

static LAYOUTS: [Layout; 3] = [COMPRESSOR, GATE, DE_ESSER];

const COMPRESSOR: Layout = Layout {
    plugin: "compressor",
    skin: skin::Window::Dynamics,
    reduction: &[0.0, -5.0, -10.0, -15.0, -20.0],
    threshold: "threshold",
    options: Options::Knobs(["lookahead", "mix"], "limiter"),
    display: Drawing::Levels {
        out: |level, value| soundcraft_dsp::compressed_level_db(level, value),
        says: |value| {
            let level = soundcraft_dsp::compressed_level_db(0.0, value);
            // As the numbers show it, without a minus before a zero.
            let level = if level > -0.05 { 0.0 } else { level };
            crate::localized_format!("0 dB comes out at {level} dB, before makeup and mix", level = format!("{level:.1}"))
        },
    },
    side_chain: Some(SideChain::LowCut(LowCut {
        on: "sc_hpf_on",
        freq: "sc_hpf_freq",
        label: "Low cut",
        switch: "Side-chain low cut",
        says: "Keeps the low end from working the compressor",
    })),
    title: "Compressor",
    knobs: &[
        [plain("knee"), plain("attack"), capped("makeup", GREEN)],
        [Main { id: "ratio", cap: None, unless: Some("limiter") }, plain("release"), capped("threshold", THRESHOLD)],
    ],
};

const GATE: Layout = Layout {
    plugin: "expander_gate",
    skin: skin::Window::Gate,
    reduction: &[0.0, -20.0, -40.0, -60.0, -80.0],
    threshold: "threshold",
    options: Options::Switches(&[("lookahead", 98.0)]),
    display: Drawing::Levels {
        out: |level, value| soundcraft_dsp::gated_level_db(level, value),
        says: |value| {
            // A level the gate turns down, whatever the threshold is.
            let from = value("threshold") - 10.0;
            let level = soundcraft_dsp::gated_level_db(from, value);
            crate::localized_format!("{from} dB comes out at {level} dB", from = format!("{from:.1}"), level = format!("{level:.1}"))
        },
    },
    side_chain: Some(SideChain::Filters {
        listen: "sc_listen",
        filters: [
            KeyFilter { label: "HF", name: "Side-chain HF", on: "sc_hf_on", kind: "sc_hf_type", freq: "sc_hf_freq" },
            KeyFilter { label: "LF", name: "Side-chain LF", on: "sc_lf_on", kind: "sc_lf_type", freq: "sc_lf_freq" },
        ],
    }),
    title: "Expander/Gate",
    knobs: &[[plain("range"), plain("attack"), plain("hold")], [plain("ratio"), plain("release"), capped("threshold", THRESHOLD)]],
};

const DE_ESSER: Layout = Layout {
    plugin: "de_esser",
    skin: skin::Window::DeEsser,
    reduction: &[0.0, -10.0, -20.0, -30.0, -40.0],
    threshold: "threshold",
    options: Options::Switches(&[("hf_only", 70.0), ("listen", 134.0)]),
    display: Drawing::Frequencies { change: |hz, gr, rate, value| soundcraft_dsp::de_essed_db(hz, gr, rate, value), freq: "freq", range: "range" },
    side_chain: None,
    title: "De-Esser",
    knobs: &[[capped("freq", GREEN), plain("range"), capped("threshold", THRESHOLD)]],
};

fn layout(plugin: &str) -> Option<&'static Layout> {
    LAYOUTS.iter().find(|l| l.plugin == plugin)
}

/// The room of the window that shows all of insert `plugin`'s controls, if it has this layout, and which of the skins'
/// windows it is.
pub(super) fn window(plugin: &str) -> Option<(Vec2, skin::Window)> {
    layout(plugin).map(|l| (l.size() + vec2(18.0, 84.0), l.skin))
}

/// Whether the display of `plugin` shows a meter or a graph of its levels, as its menu picks.
pub(super) fn has_display(plugin: &str) -> bool {
    layout(plugin).is_some_and(|l| matches!(l.display, Drawing::Levels { .. }))
}

/// Whether the window of the plugin at `at` shows these controls.
pub(super) fn shows(at: &ParamAt<'_>) -> bool {
    !at.instrument && layout(at.plugin).is_some()
}

/// The controls of the plugin at `at`, in place of the parameter list. While the display's menu is open, gives the layer
/// it is on.
pub(super) fn dynamics_panel(
    app: &mut SoundApp,
    ui: &mut Ui,
    at: &ParamAt<'_>,
    info: &'static PluginInfo,
    params: &Values,
    skin: Option<&Skin>,
) -> Option<egui::LayerId> {
    let layout = layout(at.plugin)?;
    let shown = egui::ScrollArea::both().show(ui, |ui| {
        let (all, _) = ui.allocate_exact_size(vec2(ui.available_width().max(WIDTH), layout.size().y), Sense::hover());
        let part = |left: f32, top: f32, right: f32, bottom: f32| Rect::from_min_max(pos2(left, top), pos2(right, bottom));
        let options = all.left() + LEVELS + GAP;
        let display = options + OPTIONS + GAP;
        let chain = layout.side_chain.as_ref().map(|chain| (chain, all.right() - SIDE_CHAIN));
        let display_end = chain.map_or(all.right(), |(_, left)| left - GAP);
        let below = all.top() + TOP;
        let levels = part(all.left(), all.top(), options - GAP, all.bottom());
        let [options, display] = [(options, display - GAP), (display, display_end)].map(|(l, r)| part(l, all.top(), r, below));
        let chain = chain.map(|(chain, left)| (chain, part(left, all.top(), all.right(), below)));
        let main = part(options.left(), below + GAP, all.right(), all.bottom());
        if let Some(skin) = skin {
            let p = ui.painter();
            for rect in [levels, options, main].into_iter().chain(chain.map(|(_, rect)| rect)) {
                skin.face(p, rect, None);
            }
            let (x, y) = (options.left() - GAP / 2.0, below + GAP / 2.0);
            skin.groove(p, pos2(x, all.top() + 8.0), pos2(x, all.bottom() - 8.0));
            skin.groove(p, pos2(options.left() + 8.0, y), pos2(all.right() - 8.0, y));
            skin.wear(p, layout.skin, all);
            skin.screws(p, all);
        }
        let mut panel = Panel { app, at, info, params, rect: levels, color: Tokens::current().text, lit: true, skin, left: true, instead: None };
        panel.meters(ui, layout);
        panel.rect = options;
        panel.options(ui, layout);
        panel.rect = display;
        let menu = panel.display(ui, layout);
        if let Some((chain, rect)) = chain {
            panel.rect = rect;
            panel.titled(ui, "Side-chain");
            match chain {
                SideChain::LowCut(cut) => panel.low_cut(ui, cut),
                SideChain::Filters { listen, filters } => panel.key_filters(ui, listen, filters),
            }
        }
        panel.rect = main;
        panel.main(ui, layout);
        menu
    });
    shown.inner
}

impl Panel<'_> {
    fn options(&mut self, ui: &mut Ui, layout: &Layout) {
        self.titled(ui, "Options");
        let ink = Tokens::current().text;
        let (knobs, switch) = match &layout.options {
            Options::Knobs(knobs, switch) => (knobs, switch),
            Options::Switches(switches) => {
                for (id, y) in *switches {
                    let Some(p) = self.info.param(id) else { continue };
                    // A lever stands beside its name and what it is set to; keys stand under the name.
                    let (name, x, row) = if self.skin.is_some_and(|skin| skin.hardware) { (*y, 96.0, *y) } else { (y - 13.0, 56.0, y + 11.0) };
                    self.words(ui, (self.inside(INSET, name), Align2::LEFT_CENTER), text(p.name), regular(11.5), ink, 80.0);
                    let row = Rect::from_center_size(self.inside(x, row), vec2(88.0, 22.0));
                    self.segments_or_lever(ui, p, row, self.inside(INSET, y + 16.0));
                }
                return;
            }
        };
        for (id, y) in knobs.iter().zip([60.0, 112.0]) {
            let label = self.info.param(id).map_or("", |p| text(p.name));
            self.row(ui, id, label, &Row { x: INSET, y, field: 62.0, knob: 111.0, radius: 14.0 }, |k| k);
        }
        if let Some(p) = self.info.param(switch) {
            let end = self.words(ui, (self.inside(INSET, 162.0), Align2::LEFT_CENTER), text(p.name), regular(11.5), ink, 56.0);
            let mut row = Rect::from_center_size(self.inside(105.0, 162.0), vec2(66.0, 20.0));
            if self.skin.is_some_and(|skin| skin.hardware) {
                // The word the lever is set to stands beside the name.
                row.min.x = end + 10.0;
            }
            self.segments(ui, p, row);
        }
    }

    fn low_cut(&mut self, ui: &mut Ui, side_chain: &LowCut) {
        self.lit = self.value(side_chain.on) >= 0.5;
        if let Some(p) = self.info.param(side_chain.on) {
            self.power(ui, p, text(side_chain.switch), self.inside(self.rect.width() - 17.0, 17.0));
        }
        self.row(
            ui,
            side_chain.freq,
            text(side_chain.label),
            &Row { x: INSET, y: 82.0, field: 72.0, knob: self.rect.width() - 50.0, radius: 20.0 },
            |k| k.ticks(),
        );
        self.lit = true;
        let t = Tokens::current();
        let says = text(side_chain.says).to_owned();
        let mut job = egui::text::LayoutJob::simple(says, self.font(regular(11.0)), t.text, 150.0);
        job.sections.iter_mut().for_each(|s| s.format.line_height = Some(16.0));
        let says = ui.painter().layout_job(job);
        ui.painter().galley(self.inside(INSET, 134.0), says, t.text);
    }

    /// Two filters one above the other, and the key that plays what they leave.
    fn key_filters(&mut self, ui: &mut Ui, listen: &str, filters: &[KeyFilter]) {
        let t = Tokens::current();
        if let Some(p) = self.info.param(listen) {
            let rect = Rect::from_center_size(self.inside(self.rect.width() - 36.0, 17.0), vec2(52.0, 22.0));
            self.toggle_key(ui, p, rect, [text("Listen"), text("Listen to the side-chain")]);
        }
        for (filter, y) in filters.iter().zip([58.0, 130.0]) {
            let name = text(filter.name);
            self.lit = self.value(filter.on) >= 0.5;
            if let Some(p) = self.info.param(filter.on) {
                self.power(ui, p, name, self.inside(20.0, y));
            }
            self.words(ui, (self.inside(36.0, y), Align2::LEFT_CENTER), text(filter.label), bold(11.5), t.text, 24.0);
            if let Some(p) = self.info.param(filter.kind) {
                let cells = [(78.0, 36.0), (118.0, 40.0)].map(|(x, width)| Rect::from_center_size(self.inside(x, y), vec2(width, 22.0)));
                self.color = t.eq_bands[THRESHOLD];
                self.choice_keys(ui, p, name, &cells);
                self.color = t.text;
            }
            if let Some(p) = self.info.param(filter.freq) {
                let field = Rect::from_center_size(self.inside(55.0, y + 28.0), vec2(86.0, 20.0));
                let called = format!("{name}, {}", text("Freq"));
                self.knob_of(ui, (p, &called), self.inside(self.rect.width() - 32.0, y + 18.0), 14.0, |k| k, field);
            }
        }
        self.lit = true;
    }

    fn main(&mut self, ui: &mut Ui, layout: &Layout) {
        self.titled(ui, layout.title);
        let t = Tokens::current();
        let column = self.rect.width() / 3.0;
        for (row, y) in layout.knobs.iter().zip(if layout.knobs.len() > 1 { [80.0, 172.0] } else { [77.0, 0.0] }) {
            for (n, knob) in row.iter().enumerate() {
                let label = self.info.param(knob.id).map_or("", |p| text(p.name));
                let left = column * n as f32;
                self.lit = !knob.unless.is_some_and(|id| self.value(id) >= 0.5);
                self.color = knob.cap.and_then(|band| t.eq_bands.get(band)).copied().unwrap_or(t.text);
                self.row(ui, knob.id, label, &Row { x: left + INSET, y, field: 86.0, knob: left + 150.0, radius: 25.0 }, |k| {
                    if knob.cap.is_some() { k.cap().ticks() } else { k.ticks() }
                });
            }
        }
        (self.lit, self.color) = (true, t.text);
    }

    /// The meter or the graph, as picked in its menu. Gives the layer the menu is on while it is open.
    fn display(&mut self, ui: &mut Ui, layout: &Layout) -> Option<egui::LayerId> {
        let Drawing::Levels { out, says } = &layout.display else {
            self.frequencies_or_needle(ui, layout);
            return None;
        };
        // One control whatever it shows, so the focus stays on it when that changes.
        let resp = ui.interact(self.rect, ui.scope_id().with("display"), Sense::click());
        if resp.gained_focus() {
            resp.scroll_to_me(None);
        }
        match self.app.ui.plugin_skins.display(self.at.plugin) {
            Display::Meter => self.needle(ui, &resp, layout),
            Display::Graph => match self.skin.filter(|skin| !skin.flat) {
                Some(skin) => {
                    skin.frame(ui.painter(), self.rect);
                    let glass = self.rect.shrink(skin::GLASS_FRAME);
                    skin.display(|| self.level_curve(ui, &resp, glass, layout.threshold, *out, *says));
                    skin.glare(ui.painter(), glass, true);
                }
                None => self.level_curve(ui, &resp, self.rect, layout.threshold, *out, *says),
            },
        }
        if resp.has_focus() {
            focus_ring(ui.painter(), self.rect);
        }
        skin::display_menu(self.app, &resp, self.at.plugin)
    }

    /// What is taken off by frequency, or in the looks with pictures the needle.
    fn frequencies_or_needle(&self, ui: &mut Ui, layout: &Layout) {
        let resp = ui.interact(self.rect, ui.scope_id().with("display"), Sense::hover());
        match &layout.display {
            Drawing::Frequencies { change, freq, range } if self.skin.is_none_or(|skin| skin.flat) => {
                self.frequencies(ui, &resp, *change, [freq, range]);
            }
            _ => self.needle(ui, &resp, layout),
        }
    }

    /// The ground of a drawing in `area`.
    fn ground(&self, p: &egui::Painter, area: Rect) {
        let t = Tokens::current();
        let edge = if self.skin.is_some() { Stroke::NONE } else { Stroke::new(1.0, t.border) };
        p.rect(area, 4.0, t.slot_bg, edge, egui::StrokeKind::Inside);
    }

    /// What the plugin does to a level: across what goes in, up what comes out.
    fn level_curve(&self, ui: &Ui, resp: &Response, area: Rect, threshold: &str, out: fn(f32, Value<'_>) -> f32, says: fn(Value<'_>) -> String) {
        let t = Tokens::current();
        let value = |id: &str| self.value(id);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, text("Output level by input level")));
        ui.ctx().accesskit_node_builder(resp.id, |node| node.set_value(says(&value)));
        let p = ui.painter();
        self.ground(p, area);
        if let Some(skin) = self.skin {
            skin.glare(p, area, false);
        }
        let plot = Rect::from_min_max(self.rect.min + vec2(36.0, 14.0), self.rect.max - vec2(14.0, 26.0));
        let x = |db: f32| egui::remap(db, FLOOR..=0.0, plot.x_range());
        let y = |db: f32| egui::remap(db.max(FLOOR), FLOOR..=0.0, plot.bottom()..=plot.top());
        let grid = Stroke::new(1.0, t.text_dim.gamma_multiply(0.4));
        for db in [-60.0, -40.0, -20.0, 0.0] {
            p.hline(plot.x_range(), p.round_to_pixel_center(y(db)), grid);
            p.vline(p.round_to_pixel_center(x(db)), plot.y_range(), grid);
            p.text(pos2(plot.left() - 6.0, y(db)), Align2::RIGHT_CENTER, minus(db), self.font(regular(10.5)), t.text);
            let nudge = if db == FLOOR { 8.0 } else { 0.0 };
            p.text(pos2(x(db) + nudge, plot.bottom() + 13.0), Align2::CENTER_CENTER, minus(db), self.font(regular(10.5)), t.text);
        }
        p.extend(Shape::dashed_line(&[plot.left_bottom(), plot.right_top()], Stroke::new(1.0, t.text_dim), 3.0, 4.0));
        let steps = 120u8;
        // One below the scale has no line.
        let threshold = Some(self.value(threshold).min(0.0)).filter(|db| *db >= FLOOR);
        // The bend stands exactly at the threshold.
        let mut levels: Vec<f32> = (0..=steps).map(|i| egui::lerp(FLOOR..=0.0, f32::from(i) / f32::from(steps))).chain(threshold).collect();
        levels.sort_by(f32::total_cmp);
        // What leaves below the scale isn't drawn.
        let silent = levels.iter().take_while(|db| out(**db, &value) <= FLOOR).count().saturating_sub(1);
        let line = levels.into_iter().skip(silent).map(|db| pos2(x(db), y(out(db, &value))));
        if let Some(x) = threshold.map(x) {
            let blue = Stroke::new(1.6, t.eq_bands[THRESHOLD]);
            p.extend(Shape::dashed_line(&[pos2(x, plot.top()), pos2(x, plot.bottom())], blue, 5.0, 3.0));
        }
        p.add(Shape::line(line.collect(), Stroke::new(2.4, t.text)));
    }

    /// What each frequency loses now, and at most.
    fn frequencies(&self, ui: &Ui, resp: &Response, change: Change, [freq, range]: [&str; 2]) {
        const DEEPEST: f32 = -40.0;
        const MARKS: [(f32, &str); 6] = [(500.0, "500"), (1e3, "1 k"), (2e3, "2 k"), (5e3, "5 k"), (1e4, "10 k"), (2e4, "20 k")];
        let t = Tokens::current();
        let value = |id: &str| self.value(id);
        let (now, most) = (self.reduction(), value(range));
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, text("Level taken off by frequency")));
        ui.ctx().accesskit_node_builder(resp.id, |node| {
            node.set_value(crate::localized_format!("{now} dB now, {most} dB at most", now = format!("{now:.1}"), most = format!("{most:.1}")))
        });
        let p = ui.painter();
        self.ground(p, self.rect);
        let plot = Rect::from_min_max(self.rect.min + vec2(36.0, 18.0), self.rect.max - vec2(18.0, 26.0));
        let x = |hz: f32| egui::remap((hz / 500.0).log(40.0), 0.0..=1.0, plot.x_range());
        let y = |db: f32| egui::remap_clamp(db, DEEPEST..=0.0, plot.bottom()..=plot.top());
        let grid = Stroke::new(1.0, t.text_dim.gamma_multiply(0.4));
        for db in [0.0, -10.0, -20.0, -30.0, DEEPEST] {
            p.hline(plot.x_range(), p.round_to_pixel_center(y(db)), grid);
            p.text(pos2(plot.left() - 6.0, y(db)), Align2::RIGHT_CENTER, minus(db), self.font(regular(10.5)), t.text);
        }
        for (hz, name) in MARKS {
            p.vline(p.round_to_pixel_center(x(hz)), plot.y_range(), grid);
            p.text(pos2(x(hz), plot.bottom() + 13.0), Align2::CENTER_CENTER, name, self.font(regular(10.5)), t.text);
        }
        let rate = self.app.engine.session().sample_rate.as_f64() as f32;
        let line = |gr: f32| -> Vec<Pos2> {
            let heard = (0..=90u8).map(|i| 500.0 * 40f32.powf(f32::from(i) / 90.0)).filter(|hz| *hz <= rate / 2.0);
            heard.map(|hz| pos2(x(hz), y(change(hz, gr, rate, &value)))).collect()
        };
        let edge = line(most);
        let tint = t.eq_bands[4];
        // Columns, since the shape under the line is not a convex one.
        let mut area = egui::Mesh::default();
        for (i, at) in (0u32..).zip(&edge) {
            area.colored_vertex(pos2(at.x, plot.top()), tint.gamma_multiply(0.22));
            area.colored_vertex(*at, tint.gamma_multiply(0.22));
            if i > 0 {
                area.add_triangle(2 * i - 2, 2 * i - 1, 2 * i);
                area.add_triangle(2 * i - 1, 2 * i, 2 * i + 1);
            }
        }
        p.add(area);
        p.extend(Shape::dashed_line(&edge, Stroke::new(1.4, tint), 4.0, 3.0));
        p.add(Shape::line(line(now), Stroke::new(2.4, t.text)));
        let at = x(value(freq));
        p.extend(Shape::dashed_line(&[pos2(at, plot.top()), pos2(at, plot.bottom())], Stroke::new(1.6, t.eq_bands[GREEN]), 5.0, 3.0));
    }

    /// How much is taken off, as a needle on a scale.
    fn needle(&self, ui: &Ui, resp: &Response, layout: &Layout) {
        let db = self.reduction();
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, text("Gain reduction")));
        let number = format!("{:.1} dB", if db > 0.0 { -db } else { 0.0 });
        ui.ctx().accesskit_node_builder(resp.id, |node| node.set_value(number.as_str()));
        // It has a little weight, so it swings to a level instead of jumping there.
        let shown = ui.ctx().animate_value_with_time(resp.id, db, 0.12);
        skin::needle(ui.painter(), self.skin, layout.skin, self.rect, shown, [text("Gain reduction"), &number]);
    }

    /// What this plugin takes off now, dB, as its number shows it.
    fn reduction(&self) -> f32 {
        let taken = self.app.meters.get(&self.at.tid).and_then(|m| m.insert_gr.get(self.at.slot)).copied().unwrap_or(0.0);
        (taken * 10.0).round() / 10.0
    }

    /// The levels in and out and how much is taken off, as bars with a number under each.
    fn meters(&self, ui: &mut Ui, layout: &Layout) {
        self.titled(ui, "Levels");
        let t = Tokens::current();
        let meter = self.app.meters.get(&self.at.tid);
        let [before, after] = meter.and_then(|m| m.insert_levels.get(self.at.slot)).copied().unwrap_or_default();
        let bars = egui::Rangef::new(self.rect.top() + 42.0, self.rect.bottom() - 52.0);
        let height = |db: f32| egui::remap_clamp(db, FLOOR..=0.0, bars.max..=bars.min);
        let x = |x: f32| self.rect.left() + x;
        for (at, word, name, level) in [(28.0, "In", "In level", before), (80.0, "Out", "Out level", after)] {
            let level = level.into_iter().fold(0.0, f32::max);
            let (db, number) = level_text(level);
            let lit = (db - FLOOR) / -FLOOR;
            level_bar(ui.painter(), x(at), bars, lit, |share| level_color(share, self.skin), false, self.skin);
            self.reading(ui, x(at), bars, [text(word), text(name)], &number, db.max(FLOOR));
        }
        for db in LEVEL_MARKS {
            let (y, mark) = (height(db), Stroke::new(1.0, t.text));
            ui.painter().hline(x(38.0)..=x(41.0), y, mark);
            ui.painter().hline(x(67.0)..=x(70.0), y, mark);
            ui.painter().text(pos2(x(54.0), y), Align2::CENTER_CENTER, minus(db), self.font(regular(10.0)), t.text);
        }
        // The colour of a level that is getting high, as in the bars beside it.
        let warm = level_color(0.9, self.skin);
        let full = layout.reduction.last().map_or(1.0, |db| -db);
        let db = self.reduction();
        let taken = if db > 0.0 { -db } else { 0.0 };
        level_bar(ui.painter(), x(110.0), bars, db / full, |_| warm, true, self.skin);
        self.reading(ui, x(110.0), bars, [text("GR"), text("GR, gain reduction")], &format!("{taken:.1}"), taken);
        for mark in layout.reduction {
            let y = egui::remap(-mark, 0.0..=full, bars.min..=bars.max);
            ui.painter().hline(x(120.0)..=x(123.0), y, Stroke::new(1.0, t.text));
            ui.painter().text(pos2(x(138.0), y), Align2::CENTER_CENTER, minus(*mark), self.font(regular(10.0)), t.text);
        }
        // The threshold points at the level it is compared with.
        let tip = pos2(x(16.0), height(self.value(layout.threshold)));
        let arrow = vec![tip, tip - vec2(10.0, 6.0), tip - vec2(10.0, -6.0)];
        ui.painter().add(Shape::convex_polygon(arrow, t.eq_bands[THRESHOLD], Stroke::new(0.8, t.border)));
    }

    /// The caption and number under a bar at `x`, and the meter as a screen reader hears it.
    fn reading(&self, ui: &mut Ui, x: f32, bars: egui::Rangef, [word, name]: [&str; 2], number: &str, db: f32) {
        let ink = Tokens::current().text;
        // The number of a reduction stands a little to the right, clear of the level's beside it.
        let aside = if word == text("GR") { if number.len() > 4 { 7.0 } else { 3.0 } } else { 0.0 };
        let line = |ui: &Ui, x: f32, y: f32, words: &str, font: FontId| self.words(ui, (pos2(x, y), Align2::CENTER_CENTER), words, font, ink, 44.0);
        line(ui, x, self.rect.bottom() - 32.0, word, bold(11.5));
        line(ui, x + aside, self.rect.bottom() - 15.0, number, mono(10.0));
        let area = Rect::from_x_y_ranges(x - 10.0..=x + 10.0, bars.min - 5.0..=self.rect.bottom() - 6.0);
        level_node(ui, area, name, number, db);
    }
}
