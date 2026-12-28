//! The level at the output, on a console's metal: LED columns with the peak held, the clip and limiter lamps, and the numbers.

use super::View;
use super::style::{self, ENGRAVED, LCD};
use crate::localization::text as tr;
use egui::{Align2, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use soundcraft_dsp::plugins::daft_mug::Live;

const FLOOR: f32 = -60.0;
/// What one light stands for.
const STEP: f32 = 1.5;
const LIGHTS: usize = 40;
const SILENCE: f32 = -100.0;
const CLIP: Color32 = Color32::from_rgb(0xff, 0x3b, 0x30);

/// Levels in dB, left and right.
pub(super) struct Meter {
    peak: [f32; 2],
    rms: [f32; 2],
    held: [f32; 2],
    /// Seconds the peak stays yet.
    stays: [f32; 2],
    clipped: bool,
    /// Seconds the limiter's lamp stays lit yet.
    limited: f32,
}

impl Default for Meter {
    fn default() -> Self {
        Self { peak: [SILENCE; 2], rms: [SILENCE; 2], held: [SILENCE; 2], stays: [0.0; 2], clipped: false, limited: 0.0 }
    }
}

fn db(x: f32) -> f32 {
    if x > 1.0e-5 { 20.0 * x.log10() } else { SILENCE }
}

impl Meter {
    pub(super) fn take(&mut self, live: &Live, secs: f32) {
        let (peaks, rms) = (live.take_peaks(), live.rms());
        for c in 0..2 {
            let now = db(peaks[c]);
            // Up at once, down 24 dB a second.
            self.peak[c] = now.max(self.peak[c] - 24.0 * secs).max(SILENCE);
            self.rms[c] += (db(rms[c]) - self.rms[c]) * (secs * 20.0).min(1.0);
            if now >= self.held[c] {
                (self.held[c], self.stays[c]) = (now, 1.5);
            } else if self.stays[c] > 0.0 {
                self.stays[c] -= secs;
            } else {
                self.held[c] = (self.held[c] - 24.0 * secs).max(SILENCE);
            }
            self.clipped |= now >= -0.2;
        }
        self.limited = if live.limiter_gain() < 0.995 { 0.27 } else { (self.limited - secs).max(0.0) };
    }

    pub(super) fn moving(&self) -> bool {
        self.held.iter().chain(&self.rms).any(|x| *x > FLOOR) || self.limited > 0.0
    }
}

fn colour(at: f32) -> Color32 {
    match at {
        x if x >= -1.5 => CLIP,
        x if x >= -4.5 => Color32::from_rgb(0xff, 0x9f, 0x1c),
        x if x >= -12.0 => Color32::from_rgb(0xe9, 0xd8, 0x3a),
        _ => Color32::from_rgb(0x3d, 0xdc, 0x84),
    }
}

/// One column: lit up to the level, a bright light at the peak and a dimmer one where it is held.
fn column(p: &egui::Painter, r: Rect, (rms, peak, held): (f32, f32, f32)) {
    style::lcd(p, r.expand(2.0));
    let tall = r.height() / LIGHTS as f32;
    let light = |x: f32| (x > FLOOR).then(|| (((x - FLOOR) / STEP) as usize).min(LIGHTS - 1));
    let (top, stays) = (light(peak), light(held));
    for i in 0..LIGHTS {
        let from = FLOOR + i as f32 * STEP;
        let c = colour(from);
        let at = Rect::from_min_size(pos2(r.left(), r.bottom() - (i + 1) as f32 * tall + 1.0), vec2(r.width(), tall - 1.6));
        let shade = if top == Some(i) {
            c.lerp_to_gamma(Color32::WHITE, 0.4)
        } else if stays == Some(i) {
            (if held >= -0.2 { CLIP } else { c }).gamma_multiply(0.85)
        } else if rms >= from + STEP * 0.5 {
            c
        } else {
            c.gamma_multiply(0.14)
        };
        p.rect_filled(at, 0.0, shade);
    }
}

fn lamp(p: &egui::Painter, c: egui::Pos2, name: &str, on: bool, colour: Color32) {
    if on {
        p.circle_filled(c, 9.5, colour.gamma_multiply(0.4));
    }
    let face = if on { colour.lerp_to_gamma(Color32::WHITE, 0.25) } else { colour.lerp_to_gamma(Color32::BLACK, 0.62) };
    p.circle(c, 5.5, face, Stroke::new(1.0, style::black(0.85)));
    style::engraved(p, c + vec2(0.0, 15.0), Align2::CENTER_CENTER, name, 8.5);
}

pub(super) fn meter(ui: &Ui, view: &mut View, r: Rect) {
    style::metal(ui, r, 8.0, 3.2);
    let resp = ui.interact(r, ui.scope_id().with("daft_level"), Sense::click());
    let m = &mut view.meter;
    let number = |x: f32| if x <= -99.0 { "−∞".to_owned() } else { format!("{x:.1}") };
    let (peak, rms) = (m.held[0].max(m.held[1]), m.rms[0].max(m.rms[1]));
    let said = format!("{} {} dB{}", tr("Level"), number(peak), if m.clipped { ", CLIP" } else { "" });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &said));
    let p = ui.painter();
    style::engraved(p, pos2(r.center().x, r.top() + 19.0), Align2::CENTER_CENTER, tr("LEVEL"), 10.5);
    lamp(p, pos2(r.left() + r.width() * 0.29, r.top() + 36.0), "CLIP", m.clipped, CLIP);
    lamp(p, pos2(r.left() + r.width() * 0.71, r.top() + 36.0), "LIM", m.limited > 0.0, Color32::from_rgb(0xff, 0xa3, 0x1a));
    let shown = Rect::from_min_max(pos2(r.left() + 8.0, r.bottom() - 84.0), r.max - vec2(8.0, 12.0));
    style::lcd(p, shown);
    let crest = if peak > -99.0 && rms > -99.0 { format!("{:.1}", peak - rms) } else { "--".into() };
    let cyan = Color32::from_rgb(0x6f, 0xd6, 0xe8);
    for (i, (name, value, ink)) in
        [(tr("PEAK"), number(peak), if peak >= -0.2 { CLIP } else { LCD }), ("RMS", number(rms), LCD), ("Δ", crest, cyan)].into_iter().enumerate()
    {
        let y = shown.top() + 14.0 + i as f32 * 21.0;
        p.text(pos2(shown.left() + 6.0, y), Align2::LEFT_CENTER, name, style::strong(8.5), ENGRAVED.gamma_multiply(0.55));
        p.text(pos2(shown.right() - 6.0, y), Align2::RIGHT_CENTER, value, crate::theme::mono(11.5), ink);
    }
    let bars = Rect::from_min_max(pos2(r.left() + 8.0, r.top() + 67.0), pos2(r.right() - 8.0, shown.top() - 22.0));
    let wide = (bars.width() - 34.0) / 2.0;
    let columns = [bars.with_max_x(bars.left() + wide), bars.with_min_x(bars.right() - wide)];
    for (c, (bar, name)) in columns.into_iter().zip(["L", "R"]).enumerate() {
        column(p, bar, (m.rms[c], m.peak[c], m.held[c]));
        style::engraved(p, pos2(bar.center().x, bar.bottom() + 11.0), Align2::CENTER_CENTER, name, 10.0);
    }
    for at in [0, -3, -6, -12, -18, -24, -36, -48, -60] {
        let y = egui::remap(at as f32, FLOOR..=0.0, bars.bottom()..=bars.top());
        for x in [columns[0].right() + 3.0, columns[1].left() - 6.0] {
            p.hline(x..=x + 3.0, y, Stroke::new(1.0, style::white(0.2)));
        }
        let ink = if at >= -3 { Color32::from_rgb(0xff, 0x7b, 0x6e) } else { ENGRAVED.gamma_multiply(0.8) };
        p.text(pos2(bars.center().x, y), Align2::CENTER_CENTER, at, style::strong(9.0), ink);
    }
    crate::widgets::show_focus(p, r, &resp);
    let help = tr("Output level: lit up to the RMS level, brighter at the peak, which is held. Click to clear the peak and the clip lamp.");
    if resp.on_hover_text(help).clicked() {
        *m = Meter::default();
    }
}
