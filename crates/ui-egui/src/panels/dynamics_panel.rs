//! The Compressor's window: its levels in and out and its gain reduction beside what it does to them. Every control edits
//! its parameter as a row of the parameter list does.

use egui::{Align2, FontId, Rect, Response, Sense, Shape, Stroke, Vec2, pos2, vec2};
use soundcraft_dsp::PluginInfo;

use super::plugin_controls::{INSET, Panel, Row, Values, level_bar, level_color, level_node, level_text, minus};
use super::plugins::ParamAt;
use super::{SoundApp, Tokens, Ui, bold, mono, regular};
use crate::localization::text;
use crate::skin::{self, Display, Skin};
use crate::widgets::focus_ring;

/// The plugin whose window has these controls in place of the parameter list.
pub(super) const PLUGIN: &str = "compressor";
/// The window that shows all of them.
pub(super) const WINDOW: Vec2 = vec2(WIDTH + 18.0, HEIGHT + 84.0);
const WIDTH: f32 = 780.0;
const HEIGHT: f32 = 422.0;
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
/// The gain reduction's scale, dB, and what fills its bar; the number goes on past it.
const REDUCTION_MARKS: [f32; 5] = [0.0, -5.0, -10.0, -15.0, -20.0];
const REDUCTION_FULL: f32 = 20.0;

/// The colours, by equalizer band, of the threshold everywhere it shows, and of makeup.
const THRESHOLD: usize = 2;
const MAKEUP: usize = 3;

/// The main knobs, and the band whose colour the cap has of the ones used most.
const KNOBS: [[(&str, Option<usize>); 3]; 2] =
    [[("knee", None), ("attack", None), ("makeup", Some(MAKEUP))], [("ratio", None), ("release", None), ("threshold", Some(THRESHOLD))]];

/// Whether the window of the plugin at `at` shows these controls.
pub(super) fn shows(at: &ParamAt<'_>) -> bool {
    !at.instrument && at.plugin == PLUGIN
}

/// The panels of the compressor at `at`. While the display's menu is open, gives the layer it is on.
pub(super) fn dynamics_panel(
    app: &mut SoundApp,
    ui: &mut Ui,
    at: &ParamAt<'_>,
    info: &'static PluginInfo,
    params: &Values,
    skin: Option<&Skin>,
) -> Option<egui::LayerId> {
    let shown = egui::ScrollArea::both().show(ui, |ui| {
        let (all, _) = ui.allocate_exact_size(vec2(ui.available_width().max(WIDTH), HEIGHT), Sense::hover());
        let part = |left: f32, top: f32, right: f32, bottom: f32| Rect::from_min_max(pos2(left, top), pos2(right, bottom));
        let options = all.left() + LEVELS + GAP;
        let display = options + OPTIONS + GAP;
        let chain = all.right() - SIDE_CHAIN;
        let below = all.top() + TOP;
        let levels = part(all.left(), all.top(), options - GAP, all.bottom());
        let [options, display, chain] =
            [(options, display - GAP), (display, chain - GAP), (chain, all.right())].map(|(l, r)| part(l, all.top(), r, below));
        let main = part(options.left(), below + GAP, all.right(), all.bottom());
        if let Some(skin) = skin {
            let p = ui.painter();
            for rect in [levels, options, chain, main] {
                skin.face(p, rect, None);
            }
            let (x, y) = (options.left() - GAP / 2.0, below + GAP / 2.0);
            skin.groove(p, pos2(x, all.top() + 8.0), pos2(x, all.bottom() - 8.0));
            skin.groove(p, pos2(options.left() + 8.0, y), pos2(all.right() - 8.0, y));
            skin.wear(p, skin::Window::Dynamics, all);
            skin.screws(p, all);
        }
        let mut panel = Panel { app, at, info, params, rect: levels, color: Tokens::current().text, lit: true, skin, left: true };
        panel.meters(ui);
        panel.rect = options;
        panel.options(ui);
        panel.rect = display;
        let menu = panel.display(ui);
        panel.rect = chain;
        panel.side_chain(ui);
        panel.rect = main;
        panel.main(ui);
        menu
    });
    shown.inner
}

impl Panel<'_> {
    fn options(&mut self, ui: &mut Ui) {
        self.titled(ui, "Options");
        for (id, y) in [("lookahead", 60.0), ("mix", 112.0)] {
            let label = self.info.param(id).map_or("", |p| text(p.name));
            self.row(ui, id, label, &Row { x: INSET, y, field: 62.0, knob: 111.0, radius: 14.0 }, |k| k);
        }
        if let Some(p) = self.info.param("limiter") {
            let end = self.words(ui, (self.inside(INSET, 162.0), Align2::LEFT_CENTER), text(p.name), regular(11.5), Tokens::current().text, 56.0);
            let mut row = Rect::from_center_size(self.inside(105.0, 162.0), vec2(66.0, 20.0));
            if self.skin.is_some_and(|skin| skin.hardware) {
                // The word the lever is set to stands beside the name.
                row.min.x = end + 10.0;
            }
            self.segments(ui, p, row);
        }
    }

    /// The cut that what the compressor listens to goes through.
    fn side_chain(&mut self, ui: &mut Ui) {
        self.titled(ui, "Side-chain");
        self.lit = self.value("sc_hpf_on") >= 0.5;
        if let Some(p) = self.info.param("sc_hpf_on") {
            self.power(ui, p, text("Side-chain low cut"), self.inside(self.rect.width() - 17.0, 17.0));
        }
        let row = Row { x: INSET, y: 82.0, field: 72.0, knob: self.rect.width() - 50.0, radius: 20.0 };
        self.row(ui, "sc_hpf_freq", text("Low cut"), &row, |k| k.ticks());
        self.lit = true;
        let t = Tokens::current();
        let says = text("Keeps the low end from working the compressor").to_owned();
        let mut job = egui::text::LayoutJob::simple(says, self.font(regular(11.0)), t.text, 150.0);
        job.sections.iter_mut().for_each(|s| s.format.line_height = Some(16.0));
        let says = ui.painter().layout_job(job);
        ui.painter().galley(self.inside(INSET, 134.0), says, t.text);
    }

    fn main(&mut self, ui: &mut Ui) {
        self.titled(ui, "Compressor");
        let t = Tokens::current();
        let column = self.rect.width() / 3.0;
        for (row, y) in KNOBS.iter().zip([80.0, 172.0]) {
            for (n, (id, cap)) in row.iter().enumerate() {
                let label = self.info.param(id).map_or("", |p| text(p.name));
                let left = column * n as f32;
                // Limit has a ratio of its own.
                self.lit = *id != "ratio" || self.value("limiter") < 0.5;
                self.color = cap.and_then(|band| t.eq_bands.get(band)).copied().unwrap_or(t.text);
                self.row(ui, id, label, &Row { x: left + INSET, y, field: 86.0, knob: left + 150.0, radius: 25.0 }, |k| {
                    if cap.is_some() { k.cap().ticks() } else { k.ticks() }
                });
            }
        }
        (self.lit, self.color) = (true, t.text);
    }

    /// The meter or the graph, as picked in its menu. Gives the layer the menu is on while it is open.
    fn display(&mut self, ui: &mut Ui) -> Option<egui::LayerId> {
        // One control whatever it shows, so the focus stays on it when that changes.
        let resp = ui.interact(self.rect, ui.scope_id().with("display"), Sense::click());
        if resp.gained_focus() {
            resp.scroll_to_me(None);
        }
        match self.app.ui.plugin_skins.display(self.at.plugin) {
            Display::Meter => self.needle(ui, &resp),
            Display::Graph => match self.skin.filter(|skin| !skin.flat) {
                Some(skin) => {
                    skin.frame(ui.painter(), self.rect);
                    let glass = self.rect.shrink(skin::GLASS_FRAME);
                    skin.display(|| self.level_curve(ui, &resp, glass));
                    skin.glare(ui.painter(), glass, true);
                }
                None => self.level_curve(ui, &resp, self.rect),
            },
        }
        if resp.has_focus() {
            focus_ring(ui.painter(), self.rect);
        }
        skin::display_menu(self.app, &resp, self.at.plugin)
    }

    /// What the plugin does to a level: across what goes in, up what comes out.
    fn level_curve(&self, ui: &Ui, resp: &Response, area: Rect) {
        let t = Tokens::current();
        let out = |db: f32| soundcraft_dsp::compressed_level_db(db, |id| self.value(id));
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, text("Output level by input level")));
        // As the numbers show it, without a minus before a zero.
        let loudest = if out(0.0) > -0.05 { 0.0 } else { out(0.0) };
        let says = crate::localized_format!("0 dB comes out at {level} dB, before makeup and mix", level = format!("{loudest:.1}"));
        ui.ctx().accesskit_node_builder(resp.id, |node| node.set_value(says));
        let p = ui.painter();
        let edge = if self.skin.is_some() { Stroke::NONE } else { Stroke::new(1.0, t.border) };
        p.rect(area, 4.0, t.slot_bg, edge, egui::StrokeKind::Inside);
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
        let threshold = self.value("threshold").clamp(FLOOR, 0.0);
        // The bend stands exactly at the threshold.
        let mut levels: Vec<f32> = (0..=steps).map(|i| egui::lerp(FLOOR..=0.0, f32::from(i) / f32::from(steps))).chain([threshold]).collect();
        levels.sort_by(f32::total_cmp);
        // What leaves below the scale isn't drawn.
        let silent = levels.iter().take_while(|db| out(**db) <= FLOOR).count().saturating_sub(1);
        let line = levels.into_iter().skip(silent).map(|db| pos2(x(db), y(out(db))));
        let threshold = x(threshold);
        let blue = Stroke::new(1.6, t.eq_bands[THRESHOLD]);
        p.extend(Shape::dashed_line(&[pos2(threshold, plot.top()), pos2(threshold, plot.bottom())], blue, 5.0, 3.0));
        p.add(Shape::line(line.collect(), Stroke::new(2.4, t.text)));
    }

    /// How much is taken off, as a needle on a scale.
    fn needle(&self, ui: &Ui, resp: &Response) {
        let db = self.reduction();
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, text("Gain reduction")));
        let number = format!("{:.1} dB", if db > 0.0 { -db } else { 0.0 });
        ui.ctx().accesskit_node_builder(resp.id, |node| node.set_value(number.as_str()));
        // It has a little weight, so it swings to a level instead of jumping there.
        let shown = ui.ctx().animate_value_with_time(resp.id, db, 0.12);
        skin::needle(ui.painter(), self.skin, skin::Window::Dynamics, self.rect, shown, [text("Gain reduction"), &number]);
    }

    /// What this plugin takes off now, dB, as its number shows it.
    fn reduction(&self) -> f32 {
        let taken = self.app.meters.get(&self.at.tid).and_then(|m| m.insert_gr.get(self.at.slot)).copied().unwrap_or(0.0);
        (taken * 10.0).round() / 10.0
    }

    /// The levels in and out and how much is taken off, as bars with a number under each.
    fn meters(&self, ui: &mut Ui) {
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
        let db = self.reduction();
        let taken = if db > 0.0 { -db } else { 0.0 };
        level_bar(ui.painter(), x(110.0), bars, db / REDUCTION_FULL, |_| warm, true, self.skin);
        self.reading(ui, x(110.0), bars, [text("GR"), text("GR, gain reduction")], &format!("{taken:.1}"), taken);
        for mark in REDUCTION_MARKS {
            let y = egui::remap(-mark, 0.0..=REDUCTION_FULL, bars.min..=bars.max);
            ui.painter().hline(x(120.0)..=x(123.0), y, Stroke::new(1.0, t.text));
            ui.painter().text(pos2(x(138.0), y), Align2::CENTER_CENTER, minus(mark), self.font(regular(10.0)), t.text);
        }
        // The threshold points at the level it is compared with.
        let tip = pos2(x(16.0), height(self.value("threshold")));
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
