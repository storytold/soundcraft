//! The pad's equalizer: what it does over what the pad sounds like, a handle for each band, and the band's settings.

use super::sound::{line, list, row, switch};
use super::style::{self, CYAN, DIM, INK, Look, PINK, VIOLET};
use super::{Cx, View, set, wave};
use crate::SoundApp;
use crate::localization::text as tr;
use egui::{Align2, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_dsp::plugins::daft_mug::{BANDS, EqBand, EqType, band_of, pad_param, response_db};

const LOW: f32 = 20.0;
const HIGH: f32 = 20_000.0;
/// How far the graph goes up and down, in dB.
const TALL: f32 = 18.0;
const COLOURS: [Color32; 4] =
    [Color32::from_rgb(0xff, 0x9a, 0x3d), Color32::from_rgb(0x4d, 0xc8, 0xff), Color32::from_rgb(0x8f, 0x7b, 0xff), Color32::from_rgb(0xff, 0x5c, 0x9a)];

fn colour(band: usize) -> Color32 {
    COLOURS.get(band).copied().unwrap_or(CYAN)
}

fn has_gain(band: &EqBand) -> bool {
    band.kind != EqType::HighPass && band.kind != EqType::LowPass
}

pub(super) const HEIGHT: f32 = 100.0 + 276.0 + 46.0 + 108.0 + 12.0 + 26.0 + 36.0 + 108.0;

pub(super) fn eq(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    wave::overview(app, ui, cx, view, r.with_max_y(r.top() + 90.0));
    graph(app, ui, cx, view, Rect::from_min_size(r.min + vec2(0.0, 100.0), vec2(r.width(), 262.0)));
    let band = view.band.min(BANDS - 1);
    let name = |what: &str| format!("eq{}_{what}", band + 1);
    let mut x = r.left();
    let y = r.top() + 379.0;
    let mut next = |wide: f32, gap: f32| {
        let at = Rect::from_min_size(pos2(x, y), vec2(wide, 34.0));
        x += wide + gap;
        at
    };
    switch(app, ui, cx, ("eq_on", "EQ on", "Turns the pad's whole equalizer on or off, without a click"), next(110.0, 16.0));
    for b in 0..BANDS {
        let at = next(44.0, if b + 1 == BANDS { 20.0 } else { 6.0 });
        let label = crate::localized_format!("Band {n}", n = b + 1);
        let resp = ui.interact(at, ui.scope_id().with(("daft_band", b)), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, b == band, &label));
        let p = ui.painter();
        style::glass(p, at, 10.0, colour(b), if b == band { 1.6 } else { 0.0 }, if resp.hovered() { 1.3 } else { 1.0 });
        p.text(at.center(), Align2::CENTER_CENTER, b + 1, style::strong(13.0), INK);
        crate::widgets::show_focus(p, at, &resp);
        if resp.on_hover_text(label).clicked() {
            view.band = b;
        }
    }
    if let Some(live) = &cx.live {
        let on = live.soloed_band(cx.pad).is_some();
        let resp = style::button(ui, next(150.0, 6.0), tr("Listen to the Band"), Look::Glass, Some(on), true);
        let tip = tr("Hears only what is around the chosen band's frequency, to find a sound that disturbs. It is not saved, nor exported.");
        if resp.on_hover_text(tip).clicked() {
            live.solo_band(cx.pad, (!on).then_some(band));
        } else if on {
            live.solo_band(cx.pad, Some(band));
        }
    }
    switch(app, ui, cx, (&name("on"), "Band on", ""), next(130.0, 10.0));
    list(app, ui, cx, (&name("type"), "Type"), next(230.0, 0.0), Look::Glass);
    let rows = Rect::from_min_size(pos2(r.left(), r.top() + 422.0), vec2(r.width().min(760.0), 108.0));
    let now = band_of(cx.pad, band, |p| cx.ins.params.get(p.id).copied().unwrap_or(p.default));
    line(app, ui, cx, &name("freq"), ("Frequency", "The middle of the band, or where a filter begins"), (row(rows, 0), 110.0), true);
    line(app, ui, cx, &name("gain"), ("Gain", "Makes the band louder or softer"), (row(rows, 1), 110.0), has_gain(&now));
    line(app, ui, cx, &name("q"), ("Q", "High is narrow and exact, low is wide and gentle"), (row(rows, 2), 110.0), true);
    let y = rows.bottom() + 12.0;
    let p = ui.painter();
    p.text(pos2(r.left(), y + 11.0), Align2::LEFT_CENTER, tr("DYNAMICS OF THE BAND"), style::strong(12.0), CYAN);
    p.hline(r.x_range(), y + 24.0, Stroke::new(1.0, style::white(0.10)));
    list(app, ui, cx, (&name("dyn"), "Dynamics"), Rect::from_min_size(pos2(r.left(), y + 30.0), vec2(330.0, 28.0)), Look::Glass);
    let moving = cx.v(&name("dyn")) >= 0.5;
    let wide = r.width().min(1000.0) / 2.0;
    for (k, (what, label, tip)) in [
        ("thr", "Threshold", "The level in the band where it begins to act"),
        ("ratio", "Ratio", "How strongly it acts: 1 is not at all"),
        ("att", "Attack", "How fast it acts"),
        ("rel", "Release", "How fast it lets go"),
        ("knee", "Knee", "How gently it begins (0 = at once)"),
        ("range", "Range", "How far over the threshold the band has its whole gain"),
    ]
    .into_iter()
    .enumerate()
    {
        let at = Rect::from_min_size(pos2(r.left() + (k / 3) as f32 * wide, y + 62.0 + (k % 3) as f32 * 36.0), vec2(wide - 20.0, 36.0));
        line(app, ui, cx, &name(what), (label, tip), (at, 90.0), moving);
    }
}

fn graph(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, whole: Rect) {
    let bands: Vec<EqBand> = (0..BANDS).map(|b| band_of(cx.pad, b, |p| cx.ins.params.get(p.id).copied().unwrap_or(p.default))).collect();
    let rate = app.engine.session().sample_rate.hz() as f32;
    let r = Rect::from_min_max(whole.min + vec2(40.0, 12.0), whole.max - vec2(14.0, 24.0));
    let x = |hz: f32| egui::remap(hz.max(LOW).ln(), LOW.ln()..=HIGH.ln(), r.x_range());
    let y = |db: f32| egui::remap_clamp(db, -TALL..=TALL, r.bottom()..=r.top());
    let p = ui.painter();
    style::glass(p, whole, 12.0, INK, 0.0, 0.8);
    for db in (-18..=18).step_by(6) {
        p.hline(r.x_range(), y(db as f32), Stroke::new(1.0, style::white(if db == 0 { 0.28 } else { 0.08 })));
        p.text(pos2(r.left() - 6.0, y(db as f32)), Align2::RIGHT_CENTER, db, style::font(10.5), DIM);
    }
    for hz in [20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0, 20_000.0] {
        p.vline(x(hz), r.y_range(), Stroke::new(1.0, style::white(0.08)));
        let name = if hz >= 1000.0 { format!("{:.0}k", hz / 1000.0) } else { format!("{hz:.0}") };
        p.text(pos2(x(hz), r.bottom() + 12.0), Align2::CENTER_CENTER, name, style::font(10.5), DIM);
    }
    let p = &p.with_clip_rect(p.clip_rect().intersect(r));
    if let Some(live) = &cx.live {
        spectrum(p, r, live, rate, &x);
    }
    let on = cx.v("eq_on") >= 0.5;
    let steps = (r.width() / 3.0) as usize;
    let curve: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let at = i as f32 / steps.max(1) as f32;
            let hz = egui::lerp(LOW.ln()..=HIGH.ln(), at).exp();
            pos2(egui::lerp(r.x_range(), at), y(response_db(&bands, hz, rate)))
        })
        .collect();
    under(p, &curve, y(0.0), CYAN.gamma_multiply(0.22), VIOLET.gamma_multiply(0.05));
    p.add(egui::Shape::line(curve, Stroke::new(2.0, if on { CYAN } else { DIM.gamma_multiply(0.6) })));
    for (b, band) in bands.iter().enumerate() {
        let at = pos2(x(band.freq), y(if has_gain(band) { band.gain_db } else { 0.0 }));
        node(app, ui, cx, view, (b, band), (r, at, band.on && on));
    }
}

/// Fills between a curve and a level.
fn under(p: &egui::Painter, curve: &[egui::Pos2], level: f32, near: Color32, far: Color32) {
    let mut mesh = egui::Mesh::default();
    for (i, at) in curve.iter().enumerate() {
        mesh.colored_vertex(*at, near);
        mesh.colored_vertex(pos2(at.x, level), far);
        let k = i as u32 * 2;
        if i > 0 {
            mesh.add_triangle(k - 2, k - 1, k);
            mesh.add_triangle(k - 1, k, k + 1);
        }
    }
    p.add(mesh);
}

/// A band's handle on the graph: across for its frequency, up for its gain, the wheel for its Q; a double-click puts it back.
fn node(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, (b, band): (usize, &EqBand), (r, at, on): (Rect, egui::Pos2, bool)) {
    let resp = ui.interact(Rect::from_center_size(at, vec2(24.0, 24.0)), ui.scope_id().with(("daft_node", b)), Sense::click_and_drag());
    let name = crate::localized_format!("Band {n}", n = b + 1);
    let chosen = view.band == b;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, chosen, &name));
    if resp.clicked() || resp.drag_started() {
        view.band = b;
    }
    let step = format!("daft_node:{}:{}:{b}", cx.tid.0, cx.pad);
    let mut give = |app: &mut SoundApp, what: &str, v: f32| {
        if let Some(p) = pad_param(cx.pad, &format!("eq{}_{what}", b + 1)) {
            let _ = app.engine.execute_merged("mix.instrument_param", &json!({"track": cx.tid.0, "param": p.id, "value": p.clamp(v)}), &step);
        }
    };
    if resp.dragged()
        && let Some(to) = resp.interact_pointer_pos()
    {
        give(app, "freq", egui::remap_clamp(to.x, r.x_range(), LOW.ln()..=HIGH.ln()).exp());
        if has_gain(band) {
            give(app, "gain", (egui::remap_clamp(to.y, r.top()..=r.bottom(), TALL..=-TALL) * 10.0).round() / 10.0);
        }
    }
    if resp.hovered() {
        // The wheel turns the band's Q here, and does not scroll the page.
        let turned = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta).y);
        if turned != 0.0 {
            give(app, "q", band.q * (turned * 0.008).exp());
        }
    }
    if resp.double_clicked() {
        for what in ["freq", "gain", "q"] {
            if let Some(p) = pad_param(cx.pad, &format!("eq{}_{what}", b + 1)) {
                set(app, cx, &format!("eq{}_{what}", b + 1), p.default);
            }
        }
    }
    let p = ui.painter();
    let fill = colour(b).gamma_multiply(if on { 1.0 } else { 0.35 });
    let size = if chosen { 9.0 } else { 7.0 };
    if chosen || resp.hovered() {
        p.circle_filled(at, size + 5.0, fill.gamma_multiply(0.25));
    }
    p.circle_filled(at, size, fill);
    p.text(at, Align2::CENTER_CENTER, b + 1, style::strong(10.0), style::black(0.75));
    crate::widgets::show_focus(p, Rect::from_center_size(at, vec2(20.0, 20.0)), &resp);
}

/// What the pad sounds like now, behind the curve; louder as it goes up, so that music looks level.
fn spectrum(p: &egui::Painter, r: Rect, live: &soundcraft_dsp::plugins::daft_mug::Live, rate: f32, x: &impl Fn(f32) -> f32) {
    let (samples, _) = live.recent();
    if live.pad_silent(&samples) {
        return;
    }
    let size = samples.len();
    let db = soundcraft_dsp::spectrum::magnitude_db(&samples, size);
    let mut line: Vec<egui::Pos2> = Vec::new();
    for (k, level) in db.iter().enumerate().skip(1) {
        let hz = soundcraft_dsp::spectrum::bin_hz(k, size, rate);
        let at = x(hz);
        if at > r.right() {
            break;
        }
        let level = level + 4.5 * (hz / 1000.0).log2();
        let y = egui::remap_clamp(level, -85.0..=0.0, r.bottom()..=r.top() + r.height() * 0.08);
        match line.last_mut() {
            Some(last) if at - last.x < 2.0 => last.y = last.y.min(y),
            _ => line.push(pos2(at, y)),
        }
    }
    under(p, &line, r.bottom(), PINK.gamma_multiply(0.40), VIOLET.gamma_multiply(0.10));
    p.add(egui::Shape::line(line, Stroke::new(1.4, style::white(0.6))));
}
