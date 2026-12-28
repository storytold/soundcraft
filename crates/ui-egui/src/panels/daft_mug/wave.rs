//! The pad's sample: a small view of it with the part that plays, and the one of its editor, where that part is set, with a time
//! ruler and a zoom.

use super::style::{self, CYAN, DIM, INK, VIOLET};
use super::word as tr;
use super::{Cx, View, pads};
use crate::SoundApp;
use egui::{Align2, Color32, CursorIcon, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_dsp::plugins::daft_mug::pad_param;
use soundcraft_model::SourceAudio;
use std::sync::Arc;

const RULER: f32 = 20.0;
const BAR: f32 = 12.0;
const MOST: f32 = 512.0;
/// The shortest part that plays, of the sample.
const LEAST: f32 = 0.0005;

type Peaks = Vec<(f32, f32)>;

/// What of the sample the editor shows, and the peaks last drawn.
pub(super) struct Waves {
    pub(super) zoom: f32,
    pub(super) from: f32,
    /// By view: the sample, the width, and the part, then the lowest and highest of each pixel.
    drawn: Vec<(&'static str, [u64; 4], Arc<Peaks>)>,
}

impl Default for Waves {
    fn default() -> Self {
        Self { zoom: 1.0, from: 0.0, drawn: Vec::new() }
    }
}

impl Waves {
    pub(super) fn fit(&mut self) {
        (self.zoom, self.from) = (1.0, 0.0);
    }

    fn show(&mut self, zoom: f32, from: f32) {
        self.zoom = zoom.clamp(1.0, MOST);
        self.from = from.clamp(0.0, (1.0 - 1.0 / self.zoom).max(0.0));
    }

    /// Zooms with the place `at` of the sample staying where it is.
    fn zoom_at(&mut self, at: f32, by: f32) {
        let place = (at - self.from) * self.zoom;
        let zoom = (self.zoom * by).clamp(1.0, MOST);
        self.show(zoom, at - place / zoom);
    }

    pub(super) fn zoom_by(&mut self, by: f32) {
        self.zoom_at(self.from + 0.5 / self.zoom, by);
    }

    pub(super) fn zoom_to(&mut self, a: f32, b: f32) {
        let span = (b - a).abs().max(0.002);
        self.show(1.0 / (span * 1.2).min(1.0), a.min(b) - span * 0.1);
    }

    /// The peaks of `audio` from `from` over `1 / zoom` of it, one for each of `width` pixels.
    pub(super) fn peaks(&mut self, of: &'static str, audio: &Arc<SourceAudio>, width: usize, (from, zoom): (f32, f32)) -> Arc<Peaks> {
        let key = [Arc::as_ptr(audio) as u64, width as u64, u64::from(from.to_bits()), u64::from(zoom.to_bits())];
        if let Some((.., p)) = self.drawn.iter().find(|(name, k, _)| *name == of && *k == key) {
            return Arc::clone(p);
        }
        let l = audio.channel(0).unwrap_or_default();
        let r = audio.channel(1).unwrap_or(l);
        let frames = l.len().min(r.len());
        let at = |x: usize| ((f64::from(from) + x as f64 / width.max(1) as f64 / f64::from(zoom)) * frames as f64) as usize;
        let peaks: Peaks = (0..width)
            .map(|x| {
                let (a, b) = (at(x).min(frames), at(x + 1).max(at(x) + 1).min(frames));
                // Of a long sample not every value is read for a pixel.
                let step = ((b - a) / 2048).max(1);
                (a..b).step_by(step).map(|i| 0.5 * (l[i] + r[i])).fold((0f32, 0f32), |(lo, hi), v| (lo.min(v), hi.max(v)))
            })
            .collect();
        let peaks = Arc::new(peaks);
        self.drawn.retain(|(name, ..)| *name != of);
        self.drawn.push((of, key, Arc::clone(&peaks)));
        peaks
    }
}

fn seconds(audio: &SourceAudio) -> f32 {
    audio.frames() as f32 / audio.buffer.sample_rate.max(1) as f32
}

fn time(s: f32) -> String {
    if s >= 10.0 {
        format!("{s:.1} s")
    } else if s >= 1.0 {
        format!("{s:.2} s")
    } else {
        format!("{:.0} ms", s * 1000.0)
    }
}

/// The waveform in `r`, brighter where `plays`.
pub(super) fn draw(p: &egui::Painter, r: Rect, peaks: &Peaks, plays: impl Fn(f32) -> bool) {
    let half = r.height() * 0.44;
    for (i, (lo, hi)) in peaks.iter().enumerate() {
        let x = r.left() + i as f32 + 0.5;
        let ink = if plays(x) { CYAN.gamma_multiply(0.95) } else { DIM.gamma_multiply(0.35) };
        p.line_segment([pos2(x, r.center().y - hi * half - 0.5), pos2(x, r.center().y - lo * half + 0.5)], Stroke::new(1.0, ink));
    }
}

/// The start and the end of what plays, the lower first.
fn part(cx: &Cx<'_>) -> (f32, f32) {
    let (a, b) = (cx.v("start"), cx.v("end"));
    (a.min(b), a.max(b))
}

/// Where a loop goes round from, in the Loop mode.
fn loop_point(cx: &Cx<'_>) -> Option<f32> {
    let (lo, hi) = part(cx);
    let in_ = cx.v("loopstart") * (hi - lo);
    (cx.v("mode").round() == 3.0).then(|| if cx.v("reverse") >= 0.5 { hi - in_ } else { lo + in_ })
}

/// The whole sample, to look at; a click plays the pad.
pub(super) fn overview(app: &mut SoundApp, ui: &Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let resp = ui.interact(r, ui.scope_id().with(("daft_overview", cx.pad)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Waveform")));
    let p = ui.painter();
    style::glass(p, r, 12.0, INK, 0.0, 0.8);
    crate::widgets::show_focus(p, r, &resp);
    let Some(audio) = &cx.audio else {
        p.text(r.center(), Align2::CENTER_CENTER, tr("No sample loaded"), style::font(13.0), DIM);
        return;
    };
    let p = &p.with_clip_rect(p.clip_rect().intersect(r));
    let peaks = view.wave.peaks("overview", audio, r.width() as usize, (0.0, 1.0));
    let (lo, hi) = part(cx);
    let x = |at: f32| egui::lerp(r.x_range(), at);
    draw(p, r, &peaks, |at| at >= x(lo) && at <= x(hi));
    p.rect_filled(r.with_max_x(x(lo)), 0.0, style::black(0.35));
    p.rect_filled(r.with_min_x(x(hi)), 0.0, style::black(0.35));
    for at in [lo, hi] {
        p.vline(x(at), r.y_range(), Stroke::new(2.0, VIOLET));
    }
    marks(p, cx, r, x);
    if resp.clicked() {
        crate::panels::midi_editor::audition::tap(app, cx.tid, pads::note_of(cx, cx.pad), pads::VELOCITY);
    }
}

/// The loop's line and the place that sounds now.
fn marks(p: &egui::Painter, cx: &Cx<'_>, r: Rect, x: impl Fn(f32) -> f32) {
    if let Some(at) = loop_point(cx).map(&x).filter(|at| r.x_range().contains(*at)) {
        p.vline(at, r.y_range(), Stroke::new(1.5, CYAN.gamma_multiply(0.9)));
        p.text(pos2(at + 3.0, r.top() + 11.0), Align2::LEFT_CENTER, "LOOP", style::strong(11.0), CYAN);
    }
    if let Some(at) = cx.live.as_ref().and_then(|l| l.pad(cx.pad).1) {
        p.vline(x(at), r.y_range(), Stroke::new(1.5, Color32::WHITE));
    }
}

/// What the pointer took hold of.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Held {
    Start,
    End,
    /// A new part, from here to where the pointer is.
    New(f32),
}

/// The sample with its ruler. The start and the end are dragged, a drag elsewhere makes a new part, the wheel zooms and with Shift
/// it scrolls.
pub(super) fn editor(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let resp = ui.interact(r.with_max_y(r.bottom() - BAR), ui.scope_id().with(("daft_wave", cx.pad)), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tr("Waveform")));
    style::glass(ui.painter(), r, 12.0, INK, 0.0, 0.8);
    let Some(audio) = &cx.audio else {
        ui.painter().text(r.center(), Align2::CENTER_CENTER, tr("No sample loaded"), style::font(13.0), DIM);
        return;
    };
    let secs = seconds(audio);
    let wave = Rect::from_min_max(pos2(r.left(), r.top() + RULER), pos2(r.right(), r.bottom() - BAR - 2.0));
    wheel(ui, view, &resp, wave);
    let (zoom, from) = (view.wave.zoom, view.wave.from);
    let peaks = view.wave.peaks("editor", audio, r.width() as usize, (from, zoom));
    let x = |at: f32| wave.left() + (at - from) * zoom * wave.width();
    let p = &ui.painter().with_clip_rect(ui.clip_rect().intersect(r));
    ruler(p, wave, secs, (from, zoom), &x);
    let (lo, hi) = part(cx);
    draw(p, wave, &peaks, |at| at >= x(lo) && at <= x(hi));
    p.rect_filled(wave.with_max_x(x(lo).max(wave.left())), 0.0, style::black(0.35));
    p.rect_filled(wave.with_min_x(x(hi).min(wave.right())), 0.0, style::black(0.35));
    for (at, start) in [(lo, true), (hi, false)] {
        handle(p, wave, x(at), start, &time(at * secs));
    }
    let info = crate::localized_format!("Part: {part}   |   File: {file}", part = time((hi - lo) * secs), file = time(secs));
    let pill = Rect::from_min_size(pos2(r.right() - 262.0, wave.top() + 4.0), vec2(256.0, 16.0));
    p.rect_filled(pill, 5.0, style::black(0.45));
    p.text(pill.center(), Align2::CENTER_CENTER, info, style::font(11.0), DIM);
    marks(p, cx, wave, x);
    drag(app, ui, cx, &resp, (lo, hi), (wave, from, zoom));
    scroll_bar(ui, view, Rect::from_min_max(pos2(r.left() + 8.0, r.bottom() - BAR), pos2(r.right() - 8.0, r.bottom() - 3.0)));
}

fn ruler(p: &egui::Painter, wave: Rect, secs: f32, (from, zoom): (f32, f32), x: &impl Fn(f32) -> f32) {
    let on_show = secs / zoom;
    let steps = [0.001, 0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0];
    let step = steps.into_iter().find(|s| s / on_show.max(1.0e-6) * wave.width() >= 80.0).unwrap_or(100.0);
    let first = (from * secs / step).ceil() as usize;
    for i in (first..).take(64).take_while(|i| *i as f32 * step <= from * secs + on_show) {
        let t = i as f32 * step;
        let at = x(t / secs.max(1.0e-6));
        p.vline(at, wave.top() - 6.0..=wave.bottom(), Stroke::new(1.0, DIM.gamma_multiply(0.35)));
        p.text(pos2(at + 3.0, wave.top() - 11.0), Align2::LEFT_CENTER, time(t), style::font(11.0), DIM);
    }
}

fn handle(p: &egui::Painter, wave: Rect, x: f32, start: bool, label: &str) {
    if x < wave.left() - 6.0 || x > wave.right() + 6.0 {
        return;
    }
    p.vline(x, wave.y_range(), Stroke::new(2.0, VIOLET));
    p.rect_filled(Rect::from_min_size(pos2(x - 5.0, wave.top() + 4.0), vec2(10.0, 16.0)), 3.0, VIOLET);
    let left = if start { (x + 8.0).min(wave.right() - 66.0) } else { (x - 72.0).max(wave.left() + 2.0) };
    let at = Rect::from_min_size(pos2(left, wave.bottom() - 22.0), vec2(64.0, 16.0));
    p.rect_filled(at, 5.0, style::black(0.55));
    p.text(at.center(), Align2::CENTER_CENTER, label, style::strong(11.0), INK);
}

fn wheel(ui: &Ui, view: &mut View, resp: &egui::Response, wave: Rect) {
    let Some(at) = resp.hover_pos() else { return };
    // With all of it on show there is nothing to zoom out of: the wheel goes on down the page.
    if view.wave.zoom <= 1.0 && ui.input(|i| i.smooth_scroll_delta.y <= 0.0) {
        return;
    }
    let (turned, shift) = ui.input_mut(|i| (std::mem::take(&mut i.smooth_scroll_delta), i.modifiers.shift));
    let w = &mut view.wave;
    if shift || turned.x.abs() > turned.y.abs() {
        let by = if turned.x == 0.0 { turned.y } else { turned.x };
        w.show(w.zoom, w.from - by / wave.width() / w.zoom);
    } else if turned.y != 0.0 {
        w.zoom_at(w.from + (at.x - wave.left()) / wave.width() / w.zoom, (turned.y * 0.006).exp());
    }
}

fn drag(app: &mut SoundApp, ui: &Ui, cx: &Cx<'_>, resp: &egui::Response, (lo, hi): (f32, f32), (wave, from, zoom): (Rect, f32, f32)) {
    let place = |x: f32| (from + (x - wave.left()) / wave.width() / zoom).clamp(0.0, 1.0);
    let x = |at: f32| wave.left() + (at - from) * zoom * wave.width();
    let near = |at: egui::Pos2| {
        let (a, b) = ((x(lo) - at.x).abs(), (x(hi) - at.x).abs());
        (a.min(b) <= 14.0).then_some(if a <= b { Held::Start } else { Held::End })
    };
    if resp.hover_pos().and_then(near).is_some() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    let id = resp.id.with("held");
    if resp.drag_started()
        && let Some(o) = ui.input(|i| i.pointer.press_origin())
    {
        ui.data_mut(|d| d.insert_temp(id, near(o).unwrap_or(Held::New(place(o.x)))));
    }
    if resp.dragged()
        && let (Some(held), Some(at)) = (ui.data(|d| d.get_temp::<Held>(id)), resp.interact_pointer_pos())
    {
        let to = place(at.x);
        let (a, b) = match held {
            Held::Start => (to.min(hi - LEAST).max(0.0), hi),
            Held::End => (lo, to.max(lo + LEAST).min(1.0)),
            Held::New(o) => (o.min(to), o.max(to).max(o.min(to) + LEAST).min(1.0)),
        };
        // A sample turned round is still set by its ends.
        let turned = cx.v("start") > cx.v("end");
        for (what, v) in [("start", if turned { b } else { a }), ("end", if turned { a } else { b })] {
            if let Some(p) = pad_param(cx.pad, what).filter(|_| cx.v(what) != v) {
                let step = format!("daft_part:{}:{}", cx.tid.0, cx.pad);
                let _ = app.engine.execute_merged("mix.instrument_param", &json!({"track": cx.tid.0, "param": p.id, "value": v}), &step);
            }
        }
    }
    if resp.drag_stopped() {
        ui.data_mut(|d| d.remove::<Held>(id));
        app.engine.end_merge();
    }
    if resp.clicked() {
        crate::panels::midi_editor::audition::tap(app, cx.tid, pads::note_of(cx, cx.pad), pads::VELOCITY);
    }
}

fn scroll_bar(ui: &Ui, view: &mut View, r: Rect) {
    let w = &mut view.wave;
    let p = ui.painter();
    p.rect_filled(r, 4.0, style::white(0.06));
    let thumb = Rect::from_min_size(pos2(r.left() + w.from * r.width(), r.top()), vec2((r.width() / w.zoom).max(16.0), r.height()));
    let resp = ui.interact(r, ui.scope_id().with("daft_wave_bar"), Sense::DRAG);
    p.rect_filled(thumb.intersect(r), 4.0, style::white(if resp.hovered() || resp.dragged() { 0.40 } else { 0.25 }));
    if resp.dragged() {
        w.show(w.zoom, w.from + resp.drag_delta().x / r.width());
    }
}
