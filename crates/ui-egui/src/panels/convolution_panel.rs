//! The Convolution Reverb's window below its response: the display, and a panel for each band of the response in the
//! colour its circle has on the graph, between the times and the output. Every control edits its parameter as a row of the
//! parameter list does.

use egui::{Align2, Rect, Sense, Vec2, pos2, vec2};
use soundcraft_dsp::PluginInfo;
use soundcraft_dsp::plugins::convolution::bands::BANDS;

use super::convolution_display::{self as display, Heard};
use super::plugin_controls::Panel;
use super::plugins::ParamAt;
use super::{SoundApp, Tokens, Ui, regular};
use crate::localization::text as localization;
use crate::skin::{self, Skin};

/// The window that shows all of it: the response's row and the display over the panels.
pub(super) const WINDOW: Vec2 = vec2(952.0, 616.0);
/// The least and most height of the display, which takes what the window has over the panels.
const DISPLAY: std::ops::RangeInclusive<f32> = 150.0..=520.0;
const HEIGHT: f32 = 250.0;
const GAP: f32 = 6.0;
/// The least widths of the times' panel, a band's and the output's.
const TIME: f32 = 130.0;
const BAND: f32 = 118.0;
const OUT: f32 = 178.0;

/// A band's names, the parameters of its Decay, Level and switch, lowest band first.
pub(super) struct Band {
    pub short: &'static str,
    name: &'static str,
    pub decay: &'static str,
    pub level: &'static str,
    pub on: &'static str,
}

pub(super) const BAND_CONTROLS: [Band; BANDS] = [
    Band { short: "LF", name: "Low", decay: "lf_decay", level: "lf_level", on: "lf_on" },
    Band { short: "LMF", name: "Low mid", decay: "lmf_decay", level: "lmf_level", on: "lmf_on" },
    Band { short: "MF", name: "Mid", decay: "mf_decay", level: "mf_level", on: "mf_on" },
    Band { short: "HMF", name: "High mid", decay: "hmf_decay", level: "hmf_level", on: "hmf_on" },
    Band { short: "HF", name: "High", decay: "hf_decay", level: "hf_level", on: "hf_on" },
];

/// The bands' colours, which the equalizer's bands of the same names have.
pub(super) fn colors() -> [egui::Color32; BANDS] {
    let [_, low, low_mid, mid, high_mid, high, _] = Tokens::current().eq_bands;
    [low, low_mid, mid, high_mid, high]
}

/// The display and the panels of the reverb at `at`.
pub(super) fn convolution_panel(app: &mut SoundApp, ui: &mut Ui, at: &ParamAt<'_>, info: &'static PluginInfo, skin: Option<&Skin>) {
    // The response's row above may just have loaded another one.
    let Some(ins) = app.engine.session().track(at.tid).and_then(|t| t.mixer.inserts.get(at.slot)?.clone()) else { return };
    let heard = display::heard(app, ui, info, &ins);
    let height = (ui.available_height() - HEIGHT - 4.0 - 2.0 * ui.spacing().item_spacing.y).clamp(*DISPLAY.start(), *DISPLAY.end());
    display::display(app, ui, at, info, (&ins, &heard), height, skin);
    let widths = std::iter::once(TIME).chain([BAND; BANDS]).chain([OUT]);
    let gaps = GAP * (BANDS + 1) as f32;
    let least = widths.clone().sum::<f32>();
    egui::ScrollArea::both().show(ui, |ui| {
        // A wider window widens every panel alike.
        let wide = ((ui.available_width() - gaps) / least).max(1.0);
        let (all, _) = ui.allocate_exact_size(vec2(least * wide + gaps, HEIGHT), Sense::hover());
        let mut left = all.left();
        let rects: Vec<Rect> = widths
            .map(|width| {
                let rect = Rect::from_min_size(pos2(left, all.top()), vec2(width * wide, HEIGHT));
                left = rect.right() + GAP;
                rect
            })
            .collect();
        let colors = colors();
        if let Some(skin) = skin {
            let p = ui.painter();
            for (n, rect) in rects.iter().enumerate() {
                let band = n.checked_sub(1).filter(|b| heard.on.get(*b) == Some(&true));
                skin.face(p, *rect, band.and_then(|b| colors.get(b).copied()));
                if n > 0 {
                    let x = rect.left() - GAP / 2.0;
                    skin.groove(p, pos2(x, all.top() + 6.0), pos2(x, all.bottom() - 6.0));
                }
            }
            skin.wear(p, skin::Window::Convolution, all);
            skin.screws(p, all);
        }
        let text = Tokens::current().text;
        let mut panel = Panel { app, at, info, params: &ins.params, rect: all, color: text, lit: true, skin, left: false, instead: None };
        let mut rects = rects.into_iter();
        if let Some(rect) = rects.next() {
            panel.rect = rect;
            panel.titled(ui, "Time");
            panel.large(ui, "pre_delay", "Pre-delay", vec2(0.0, 66.0), false);
            panel.large(ui, "length", "Length", vec2(0.0, 178.0), false);
        }
        for (b, ((band, color), rect)) in BAND_CONTROLS.iter().zip(colors).zip(rects.by_ref()).enumerate() {
            (panel.rect, panel.color, panel.lit) = (rect, color, heard.on.get(b) == Some(&true));
            panel.ring(ui, band, heard.now(b));
        }
        if let Some(rect) = rects.next() {
            (panel.rect, panel.color, panel.lit) = (rect, colors[2], true);
            panel.titled(ui, "Out");
            let side = rect.width() / 4.0;
            panel.large(ui, "mix", "Mix", vec2(-side, 66.0), true);
            panel.color = text;
            panel.large(ui, "gain", "Gain", vec2(side, 66.0), false);
            for (id, words, x) in [("low_cut", "Low Cut", -side), ("high_cut", "High Cut", side)] {
                // Where its knob starts a cut does nothing.
                let off = info.param(id).is_some_and(|p| (panel.value(id) - p.default).abs() < 0.5);
                panel.instead = off.then(|| localization("Off").to_owned());
                panel.large(ui, id, words, vec2(x, 178.0), false);
            }
        }
    });
}

impl Panel<'_> {
    /// The parameter `id` as a large knob at `place` from the panel's middle and top, its name `words` and its value under it.
    fn large(&mut self, ui: &mut Ui, id: &str, words: &str, place: Vec2, capped: bool) {
        let field = Rect::from_center_size(self.spot(place.x, place.y + 57.0), vec2(74.0, 20.0));
        let radius = if capped { 22.0 } else { 20.0 };
        self.knob(ui, id, self.spot(place.x, place.y), radius, |k| if capped { k.cap().ticks() } else { k.ticks() }, field);
        self.caption(ui, self.spot(place.x, place.y + 38.0), words, 80.0);
    }

    /// A band's panel; it rings for `seconds` now, when there is a response.
    fn ring(&mut self, ui: &mut Ui, band: &Band, seconds: Option<f32>) {
        self.face(ui);
        let on = self.info.param(band.on);
        self.header(ui, [band.short, band.name], 41.0, on);
        let field = Rect::from_center_size(self.spot(0.0, 132.0), vec2(76.0, 20.0));
        self.knob(ui, band.decay, self.spot(0.0, 71.0), 22.0, |k| k.cap().ticks().arc_from_default(), field);
        self.caption(ui, self.spot(0.0, 113.0), "Decay", self.rect.width() - 12.0);
        if let Some(seconds) = seconds {
            let color = Tokens::current().text;
            self.words(ui, (self.spot(0.0, 151.0), Align2::CENTER_CENTER), &display::seconds_text(seconds), regular(11.0), color, 80.0);
        }
        // The stock look keeps its small knobs plain.
        let small_caps = self.skin.is_some();
        let field = Rect::from_center_size(self.spot(0.0, 234.0), vec2(72.0, 20.0));
        self.knob(ui, band.level, self.spot(0.0, 186.0), 12.0, |k| if small_caps { k.cap() } else { k }, field);
        self.caption(ui, self.spot(0.0, 214.0), "Level", self.rect.width() - 12.0);
    }
}

/// How the bands of `heard` ring in words, for the response's row.
pub(super) fn ring_line(heard: &Heard) -> Option<String> {
    let longest = |of: &dyn Fn(usize) -> Option<f32>| (0..BANDS).filter_map(of).fold(None, |m: Option<f32>, s| Some(m.map_or(s, |m| m.max(s))));
    let (now, was) = (longest(&|b| heard.now(b))?.min(heard.until()), longest(&|b| heard.recorded(b))?);
    let [now, was] = [now, was].map(display::seconds_text);
    Some(if now == was {
        crate::localized_format!("Rings {time}", time = now)
    } else {
        crate::localized_format!("Rings {time} (was {was})", time = now, was = was)
    })
}
