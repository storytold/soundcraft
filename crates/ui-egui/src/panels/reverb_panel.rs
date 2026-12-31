//! The Reverb's window: what goes in on the left, what comes out on the right, and between them the type and size of the
//! space over the knobs that shape it.

use egui::{Align2, Pos2, Rect, Sense, Shape, Stroke, Vec2, pos2, vec2};
use soundcraft_dsp::PluginInfo;

use super::plugin_controls::{INSET, Panel, Row, Values};
use super::plugins::{ParamAt, value_text};
use super::{SoundApp, Tokens, Ui, bold, regular};
use crate::localization::text;
use crate::skin::{self, Skin};

/// The plugin whose window has these controls in place of the parameter list.
pub(super) const PLUGIN: &str = "reverb";
/// The room the panels need.
const SIZE: Vec2 = vec2(872.0, 434.0);
/// The window that shows them all.
pub(super) const WINDOW: Vec2 = vec2(SIZE.x + 18.0, SIZE.y + 84.0);
const GAP: f32 = 6.0;
/// The widths of the levels in, the levels out, and the low cut and the width beside the mix.
const INPUT: f32 = 134.0;
const OUTPUT: f32 = 104.0;
const BESIDE: f32 = 190.0;
/// The heights of the type and of the row under the knobs.
const TYPE: f32 = 106.0;
const BELOW: f32 = 104.0;
/// The colours, by equalizer band, of the type and the decay, and of the mix.
const SPACE: usize = 2;
const MIX: usize = 3;

/// Whether the window of the plugin at `at` shows these controls.
pub(super) fn shows(at: &ParamAt<'_>) -> bool {
    !at.instrument && at.plugin == PLUGIN
}

/// The controls of the reverb at `at`.
pub(super) fn reverb_panel(app: &mut SoundApp, ui: &mut Ui, at: &ParamAt<'_>, info: &'static PluginInfo, params: &Values, skin: Option<&Skin>) {
    egui::ScrollArea::both().show(ui, |ui| {
        let (all, _) = ui.allocate_exact_size(vec2(ui.available_width().max(SIZE.x), SIZE.y), Sense::hover());
        let part = |left: f32, top: f32, right: f32, bottom: f32| Rect::from_min_max(pos2(left, top), pos2(right, bottom));
        let (left, right) = (all.left() + INPUT + GAP, all.right() - OUTPUT - GAP);
        let (knobs, below) = (all.top() + TYPE + GAP, all.bottom() - BELOW);
        let parts = [
            part(all.left(), all.top(), left - GAP, all.bottom()),
            part(left, all.top(), right, knobs - GAP),
            part(left, knobs, right, below - GAP),
            part(left, below, left + BESIDE, all.bottom()),
            part(left + BESIDE + GAP, below, right - BESIDE - GAP, all.bottom()),
            part(right - BESIDE, below, right, all.bottom()),
            part(right + GAP, all.top(), all.right(), all.bottom()),
        ];
        if let Some(skin) = skin {
            let p = ui.painter();
            for rect in parts {
                skin.face(p, rect, None);
            }
            let middle = GAP / 2.0;
            for x in [left - middle, right + middle] {
                skin.groove(p, pos2(x, all.top() + 8.0), pos2(x, all.bottom() - 8.0));
            }
            for y in [knobs - middle, below - middle] {
                skin.groove(p, pos2(left + 8.0, y), pos2(right - 8.0, y));
            }
            for x in [left + BESIDE + middle, right - BESIDE - middle] {
                skin.groove(p, pos2(x, below + 6.0), pos2(x, all.bottom() - 6.0));
            }
            skin.wear(p, skin::Window::Reverb, all);
            skin.screws(p, all);
        }
        let mut panel = Panel { app, at, info, params, rect: all, color: Tokens::current().text, lit: true, skin, left: true, instead: None };
        for (i, rect) in parts.into_iter().enumerate() {
            panel.rect = rect;
            match i {
                0 => panel.input(ui),
                1 => panel.kinds(ui),
                2 => panel.space(ui),
                3 => panel.beside(ui, "low_cut"),
                4 => panel.dry_wet(ui),
                5 => panel.beside(ui, "width"),
                _ => panel.output_levels(ui),
            }
        }
    });
}

impl Panel<'_> {
    pub(super) fn paint_in(&mut self, band: usize) {
        self.color = Tokens::current().eq_bands[band];
    }

    fn input(&mut self, ui: &mut Ui) {
        const TOP: f32 = 94.0;
        self.titled(ui, "Input");
        let t = Tokens::current();
        self.words(ui, (self.inside(INSET, 42.0), Align2::LEFT_CENTER), text("Gain"), regular(11.5), t.text, 60.0);
        let gain = self.value("input_gain");
        if let Some(p) = self.info.param("input_gain") {
            let field = Rect::from_center_size(self.inside(33.0, 62.0), vec2(43.0, 20.0));
            let travel = (self.inside(26.0, TOP), self.rect.height() - 44.0 - TOP);
            self.fader_of(ui, (p, text("Gain, input")), travel, |f| f.ticks(6, [true, false]), field);
        }
        self.words(ui, (self.inside(26.0, self.rect.height() - 16.0), Align2::CENTER_CENTER), "dB", regular(10.0), t.text, 24.0);
        // The insert's level is read before the gain; beside the fader it follows the fader.
        let levels = self.side_levels(0).map(|level| level * 10f32.powf(gain / 20.0));
        self.level_pair(ui, "Input level", levels, ([62.0, INPUT - 18.0], TOP));
    }

    fn output_levels(&mut self, ui: &mut Ui) {
        self.titled(ui, "Output");
        self.level_pair(ui, "Output level", self.side_levels(1), ([22.0, OUTPUT - 22.0], 46.0));
    }

    fn kinds(&mut self, ui: &mut Ui) {
        const BETWEEN: f32 = 3.0;
        self.titled(ui, "Type");
        self.paint_in(SPACE);
        let middle = self.rect.width() / 2.0;
        let row = |panel: &Self, count: usize, y: f32, size: Vec2| -> Vec<Rect> {
            let place = |i: usize| middle + (i as f32 - (count as f32 - 1.0) / 2.0) * (size.x + BETWEEN);
            (0..count).map(|i| Rect::from_center_size(panel.inside(place(i), y), size)).collect()
        };
        if let Some(p) = self.info.param("type") {
            let count = p.choices.len();
            let width = (self.rect.width() - 2.0 * INSET + BETWEEN) / count.max(1) as f32 - BETWEEN;
            let cells = row(self, count, 46.0, vec2(width, 26.0));
            self.choice_keys(ui, p, text(p.name), &cells);
        }
        if let Some(p) = self.info.param("size") {
            let cells = row(self, p.choices.len(), 82.0, vec2(88.0, 24.0));
            let before = cells.first().map_or(self.rect.center(), Rect::left_center) - vec2(12.0, 0.0);
            self.words(ui, (before, Align2::RIGHT_CENTER), text(p.name), regular(11.5), Tokens::current().text, 60.0);
            self.choice_keys(ui, p, text(p.name), &cells);
        }
        self.color = Tokens::current().text;
    }

    fn space(&mut self, ui: &mut Ui) {
        self.titled(ui, "Reverb");
        let far = self.rect.width() - 176.0;
        for (id, x, y) in [("pre_delay", 22.0, 72.0), ("diffusion", 22.0, 152.0), ("damping", far, 72.0), ("lpf", far, 152.0)] {
            self.named(ui, id, self.rect.min + vec2(x, y));
        }
        let Some(p) = self.info.param("decay") else { return };
        let t = Tokens::current();
        let field = Rect::from_center_size(self.spot(0.0, 175.0), vec2(84.0, 20.0));
        self.paint_in(SPACE);
        self.left = false;
        // A type that stops sooner than Decay says shows the time that counts. The knob keeps the value for the others.
        let set = self.value(p.id);
        let lasts = Some(soundcraft_dsp::reverb_seconds(self.value("type"), set)).filter(|lasts| *lasts < set).map(|x| value_text(ui, p, x));
        self.instead.clone_from(&lasts);
        self.knob_of(ui, (p, text(p.name)), self.spot(0.0, 82.0), 42.0, |k| k.cap().ticks(), field);
        self.color = t.text;
        let at = self.spot(0.0, 153.0);
        self.words(ui, (at, Align2::CENTER_CENTER), text(p.name), bold(11.5), t.text, 120.0);
        if let Some(time) = lasts {
            let says = crate::localized_format!("This type stops after {time}", time = time);
            let resp = ui.interact(Rect::from_center_size(at, vec2(84.0, 18.0)), ui.scope_id().with("lasts"), Sense::hover());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &says));
            resp.on_hover_text(says);
        }
        self.left = true;
    }

    /// The parameter `id`, its name over its value and its knob beside them, from `at`.
    fn named(&mut self, ui: &mut Ui, id: &str, at: Pos2) {
        let at = at - self.rect.min;
        let label = self.info.param(id).map_or("", |p| text(p.name));
        self.row(ui, id, label, &Row { x: at.x, y: at.y, field: 82.0, knob: at.x + 126.0, radius: 21.0 }, |k| k.ticks());
    }

    /// The parameter `id` in a panel of its own.
    fn beside(&mut self, ui: &mut Ui, id: &str) {
        let Some(p) = self.info.param(id) else { return };
        self.titled(ui, p.name);
        let field = Rect::from_center_size(self.inside(INSET + 41.0, 58.0), vec2(82.0, 20.0));
        self.knob_of(ui, (p, text(p.name)), self.inside(self.rect.width() - 43.0, 52.0), 21.0, |k| k.ticks(), field);
    }

    fn dry_wet(&mut self, ui: &mut Ui) {
        let Some(p) = self.info.param("mix") else { return };
        self.titled(ui, p.name);
        self.paint_in(MIX);
        let t = Tokens::current();
        let (from, to, y) = (self.rect.left() + 48.0, self.rect.right() - 48.0, self.rect.top() + 70.0);
        // More of the reverb to the right.
        let wedge = |share: f32| {
            let x = egui::lerp(from..=to, share);
            vec![pos2(from, y - 20.0), pos2(x, y - 20.0 - 11.0 * share), pos2(x, y - 18.0), pos2(from, y - 18.0)]
        };
        let [ground, fill] = self.skin.map_or([t.fader_track, self.color], |skin| skin.wedge(self.color));
        ui.painter().add(Shape::convex_polygon(wedge(1.0), ground, Stroke::NONE));
        ui.painter().add(Shape::convex_polygon(wedge(p.to_normalized(self.value(p.id))), fill, Stroke::NONE));
        let field = Rect::from_center_size(self.inside(self.rect.width() - 40.0, 18.0), vec2(56.0, 20.0));
        self.left = false;
        self.fader_of(ui, (p, text(p.name)), (pos2(from, y), to - from), |f| f.level(), field);
        self.left = true;
        for (x, align, word) in [(INSET, Align2::LEFT_CENTER, "Dry"), (self.rect.width() - INSET, Align2::RIGHT_CENTER, "Wet")] {
            self.words(ui, (self.inside(x, 70.0), align), text(word), regular(11.5), t.text, 30.0);
        }
        self.color = t.text;
    }
}
