//! Cutting the pad's sample into slices, and variants of its sound.

use super::style::{self, CYAN, DIM, GREEN, INK, Look, VIOLET};
use super::word as tr;
use super::{Cx, View, pad_command, pads, pages, wave};
use crate::SoundApp;
use crate::panels::midi_editor::audition;
use egui::{Align2, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_dsp::plugins::daft_mug::PADS;
use soundcraft_dsp::plugins::daft_mug::tools::{MutateValues, Mutation, Slicing, variants as make_variants};
use std::sync::Arc;

/// How the sample is to be cut, and where that is.
pub(super) struct Slices {
    even: bool,
    sensitivity: f32,
    min_ms: f32,
    snap: bool,
    parts: usize,
    /// The first pad, when it isn't the sample's own.
    to: Option<usize>,
    /// The starts, from 0 to 1, for the sample and settings they were found with.
    found: Option<(usize, String, Vec<f32>)>,
    /// They were moved, added or taken away by hand.
    by_hand: bool,
    /// When the slice that is being heard is no longer: the next hit is the pad's own.
    until: Option<f64>,
}

impl Default for Slices {
    fn default() -> Self {
        Self { even: false, sensitivity: 0.5, min_ms: 60.0, snap: true, parts: 8, to: None, found: None, by_hand: false, until: None }
    }
}

impl Slices {
    pub(super) fn forget(&mut self) {
        self.found = None;
        self.by_hand = false;
        self.to = None;
    }

    fn first(&self, cx: &Cx<'_>) -> usize {
        self.to.unwrap_or(cx.pad)
    }

    /// Finds the slices again when the sample or a setting changed.
    fn update(&mut self, cx: &Cx<'_>) {
        let Some(audio) = &cx.audio else { return self.forget() };
        let sample = Arc::as_ptr(audio) as usize;
        let first = self.first(cx);
        let key = format!("{} {:.3} {:.0} {} {} {first}", self.even, self.sensitivity, self.min_ms, self.snap, self.parts);
        if self.found.as_ref().is_some_and(|(s, k, _)| *s == sample && *k == key) {
            return;
        }
        let how =
            if self.even { Slicing::Even(self.parts) } else { Slicing::Hits { sensitivity: self.sensitivity, min_ms: self.min_ms, snap: self.snap } };
        let l = audio.channel(0).unwrap_or_default();
        let r = audio.channel(1).unwrap_or(l);
        let starts = soundcraft_dsp::plugins::daft_mug::tools::slices(l, r, f64::from(audio.buffer.sample_rate), how, PADS - first);
        let frames = audio.frames().max(1) as f32;
        self.found = Some((sample, key, starts.into_iter().map(|s| s as f32 / frames).collect()));
        self.by_hand = false;
    }

    fn starts(&self) -> &[f32] {
        self.found.as_ref().map_or(&[], |(.., s)| s)
    }

    fn starts_mut(&mut self) -> Option<&mut Vec<f32>> {
        self.by_hand = true;
        self.found.as_mut().map(|(.., s)| s)
    }

    /// The slice at a place in the sample: its start and its end.
    fn at(&self, at: f32) -> Option<(usize, (f32, f32))> {
        let starts = self.starts();
        let i = starts.iter().rposition(|s| *s <= at)?;
        Some((i, (starts[i], starts.get(i + 1).copied().unwrap_or(1.0))))
    }
}

/// A slider of a tool's own setting, from 0 to 1, with its value to type.
fn line(ui: &mut Ui, r: Rect, label: f32, (name, shown): (&str, &str), at: &mut f32) -> Option<f32> {
    style::fit(ui.painter(), r.with_max_x(r.left() + label), egui::Align::Min, name, style::font(13.0), DIM, 1);
    let track = Rect::from_min_max(pos2(r.left() + label + 10.0, r.top()), pos2(r.right() - 88.0, r.bottom()));
    let resp = ui.interact(track.expand2(vec2(8.0, 0.0)), ui.scope_id().with(("daft_tool", name)), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::slider(true, f64::from(*at), name));
    if let Some(to) = resp.interact_pointer_pos().filter(|_| resp.is_pointer_button_down_on()) {
        *at = ((to.x - track.left()) / track.width()).clamp(0.0, 1.0);
    }
    if resp.has_focus() {
        for (key, by) in [(egui::Key::ArrowRight, 0.01), (egui::Key::ArrowLeft, -0.01)] {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)) {
                *at = (*at + by).clamp(0.0, 1.0);
            }
        }
    }
    style::slider(ui.painter(), track, *at, true);
    crate::widgets::show_focus(ui.painter(), track, &resp);
    let value = Rect::from_min_max(pos2(r.right() - 74.0, r.top() + 5.0), r.max - vec2(0.0, 5.0));
    let typed = style::value_box(ui, value, resp.id.with("value"), (name, shown), Look::Glass, true)?;
    typed.replace(',', ".").chars().filter(|c| c.is_ascii_digit() || *c == '.').collect::<String>().parse().ok()
}

/// Cuts the pad's sample and gives each pad a slice of it.
pub(super) fn slices(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let title = format!("{}  ·  {}", tr("Slice to Pads"), cx.name(cx.pad));
    let r = pages::top(ui, cx, view, r, &title);
    if cx.audio.is_none() {
        ui.painter().text(r.min + vec2(0.0, 20.0), Align2::LEFT_CENTER, tr("Load a sample to cut it."), style::font(13.0), DIM);
        return;
    }
    let help = tr(
        "Click a slice to hear it. Drag a mark to move it, double-click to add one or take it away. The file is never changed: each pad plays a part of the same sound.",
    );
    style::fit(ui.painter(), Rect::from_min_size(r.min, vec2(r.width(), 34.0)), egui::Align::Min, help, style::font(12.5), DIM, 2);
    let shown = Rect::from_min_size(r.min + vec2(0.0, 44.0), vec2(r.width(), (r.height() - 44.0 - 230.0).max(140.0)));
    draw_slices(app, ui, cx, view, shown);
    let row = |y: f32| Rect::from_min_size(pos2(r.left(), shown.bottom() + y), vec2(r.width(), 36.0));
    let part = |y: f32, x: f32, wide: f32| Rect::from_min_size(row(y).min + vec2(x, 3.0), vec2(wide, 30.0));
    let s = &mut view.slices;
    let modes = [tr("At the hits").to_owned(), tr("Equal parts").to_owned()];
    if let Some(i) = style::combo(ui, part(12.0, 0.0, 230.0), tr("Slices"), Look::Glass, Some(usize::from(s.even)), &modes) {
        s.even = i == 1;
    }
    if s.even {
        let mut at = (s.parts - 1) as f32 / 15.0;
        let typed = line(ui, part(12.0, 244.0, 360.0), 60.0, (tr("Parts"), &s.parts.to_string()), &mut at);
        s.parts = typed.map_or((at * 15.0).round() as usize + 1, |n| n as usize).clamp(1, PADS);
    } else {
        let said = format!("{:.0} %", s.sensitivity * 100.0);
        if let Some(n) = line(ui, part(12.0, 244.0, 330.0), 90.0, (tr("Sensitivity"), &said), &mut s.sensitivity) {
            s.sensitivity = (n / 100.0).clamp(0.0, 1.0);
        }
        let mut at = (s.min_ms - 10.0) / 490.0;
        let typed = line(ui, part(12.0, 590.0, 400.0), 160.0, (tr("Shortest slice"), &format!("{:.0} ms", s.min_ms)), &mut at);
        s.min_ms = typed.unwrap_or((10.0 + at * 490.0).round()).clamp(10.0, 500.0);
    }
    let label = part(54.0, 0.0, 100.0);
    style::fit(ui.painter(), label, egui::Align::Min, tr("First pad"), style::font(13.0), DIM, 1);
    let names: Vec<String> = (1..=PADS).map(|n| format!("Pad {n}")).collect();
    let first = s.first(cx);
    if let Some(i) = style::combo(ui, part(54.0, 100.0, 120.0), tr("First pad"), Look::Glass, Some(first), &names) {
        s.to = Some(i);
    }
    if !s.even {
        let on = Some(s.snap);
        if style::button(ui, part(54.0, 234.0, 260.0), tr("Cut where the sound crosses zero"), Look::Glass, on, true).clicked() {
            s.snap = !s.snap;
        }
    }
    if style::button(ui, part(54.0, 508.0, 110.0), tr("Detect"), Look::Glass, None, true).clicked() {
        s.found = None;
    }
    if style::button(ui, part(54.0, 626.0, 130.0), tr("Remove All"), Look::Glass, None, true).clicked()
        && let Some(all) = s.starts_mut()
    {
        *all = vec![0.0];
    }
    let count = s.starts().len();
    let taken = (first..(first + count).min(PADS)).filter(|p| *p != cx.pad && cx.loaded(*p)).count();
    let mut info = crate::localized_format!("Slices: {n}, on pads {first} to {last}", n = count, first = first + 1, last = (first + count).min(PADS));
    if taken > 0 {
        info.push_str("   ·   ");
        info.push_str(&crate::localized_format!("pads that lose what they have: {n} (can be undone)", n = taken));
    }
    style::fit(ui.painter(), row(94.0), egui::Align::Min, &info, style::font(13.0), DIM, 1);
    let points: Vec<f32> = s.starts().iter().map(|p| p.min(0.999_999)).collect();
    if style::button(ui, part(134.0, 0.0, 240.0), tr("Spread over the Pads"), Look::Glass, None, count > 0).clicked()
        && pad_command(app, cx, "mix.pad_slice", cx.pad, json!({"to": first + 1, "points": points}))
    {
        app.ui.say(crate::localized_format!("{n} slices on the pads", n = count));
    }
    let done = app.engine.undo_label() == Some("Slice to Pads");
    if style::button(ui, part(134.0, 250.0, 220.0), tr("Undo the Slicing"), Look::Glass, None, done).clicked() {
        let _ = app.run("edit.undo", json!({}));
    }
}

/// The sample with its cuts, and what the pointer does to them.
fn draw_slices(app: &mut SoundApp, ui: &Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let resp = ui.interact(r, ui.scope_id().with(("daft_slices", cx.pad)), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tr("Slices")));
    view.slices.update(cx);
    if view.slices.until.is_some_and(|t| app.uptime >= t) {
        view.slices.until = None;
        if let Some(live) = &cx.live {
            live.preview_region(cx.pad, None);
        }
    }
    let x = |at: f32| egui::lerp(r.x_range(), at);
    let place = |p: egui::Pos2| ((p.x - r.left()) / r.width()).clamp(0.0, 1.0);
    let near = |s: &Slices, p: egui::Pos2| s.starts().iter().position(|c| (x(*c) - p.x).abs() <= 7.0);
    let p = ui.painter_at(r);
    style::glass(&p, r, 14.0, INK, 0.0, 0.7);
    let hovered = resp.hover_pos().and_then(|h| view.slices.at(place(h)));
    let first = view.slices.first(cx);
    let own = soundcraft_mix::pads::Pads::default();
    let part = |s: &[f32], i: usize| Rect::from_x_y_ranges(x(s[i])..=x(s.get(i + 1).copied().unwrap_or(1.0)), r.top() + 6.0..=r.bottom() - 6.0);
    for i in 0..view.slices.starts().len() {
        let lit = hovered.is_some_and(|(h, _)| h == i);
        let tint = style::tinted(own.colour((first + i).min(PADS - 1)));
        p.rect_filled(part(view.slices.starts(), i), 0.0, tint.gamma_multiply(if lit { 0.34 } else { 0.16 }));
    }
    if let Some(audio) = &cx.audio {
        let peaks = view.wave.peaks("slices", audio, r.width() as usize, (0.0, 1.0));
        wave::draw(&p, r, &peaks, |_| true);
    }
    for (i, at) in view.slices.starts().iter().enumerate() {
        let c = x(*at);
        p.vline(c, r.top() + 6.0..=r.bottom() - 6.0, Stroke::new(1.0, style::white(0.75)));
        let flag = vec![pos2(c - 6.0, r.top() + 6.0), pos2(c + 6.0, r.top() + 6.0), pos2(c, r.top() + 16.0)];
        p.add(egui::Shape::convex_polygon(flag, style::white(0.75), Stroke::NONE));
        if part(view.slices.starts(), i).width() > 24.0 {
            p.text(pos2(c + 5.0, r.bottom() - 15.0), Align2::LEFT_CENTER, first + i + 1, style::strong(11.0), INK);
        }
    }
    if let Some(at) = cx.live.as_ref().and_then(|l| l.pad(cx.pad).1) {
        p.vline(x(at), r.y_range(), Stroke::new(1.5, egui::Color32::WHITE));
    }
    let Some(at) = resp.interact_pointer_pos().or(resp.hover_pos()) else { return };
    let id = resp.id.with("cut");
    if near(&view.slices, at).is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if resp.drag_started() {
        let held = ui.input(|i| i.pointer.press_origin()).and_then(|o| near(&view.slices, o));
        ui.data_mut(|d| d.insert_temp(id, held));
    }
    if resp.dragged()
        && let Some(i) = ui.data(|d| d.get_temp::<Option<usize>>(id)).flatten()
        && let Some(starts) = view.slices.starts_mut()
    {
        let low = i.checked_sub(1).and_then(|k| starts.get(k)).map_or(0.0, |s| s + 0.001);
        let high = starts.get(i + 1).map_or(0.999, |s| s - 0.001);
        if let Some(s) = starts.get_mut(i) {
            *s = place(at).clamp(low.min(high), high);
        }
    } else if resp.double_clicked() || resp.secondary_clicked() {
        let (taken, room) = (near(&view.slices, at), view.slices.starts().len() < PADS - first);
        let add = resp.double_clicked();
        if let Some(starts) = view.slices.starts_mut() {
            match taken {
                Some(i) if starts.len() > 1 => {
                    starts.remove(i);
                }
                Some(_) => {}
                None if !add => {}
                None if room => {
                    starts.push(place(at));
                    starts.sort_by(f32::total_cmp);
                }
                None => app.ui.say(tr("There are no more pads for another slice").to_string()),
            }
        }
    } else if resp.clicked()
        && let (Some((_, span)), Some(live)) = (view.slices.at(place(at)), &cx.live)
    {
        live.preview_region(cx.pad, Some(span));
        view.slices.until = Some(app.uptime + 0.25);
        audition::tap(app, cx.tid, pads::note_of(cx, cx.pad), pads::VELOCITY);
    }
}

/// The variants on offer.
pub(super) struct Variants {
    seed: u32,
    how: Mutation,
    /// How many there are, as they are now among them.
    count: usize,
    picked: usize,
    playing: Option<(usize, f64)>,
}

impl Default for Variants {
    fn default() -> Self {
        Self { seed: 1, how: Mutation { amount: 0.4, ..Mutation::default() }, count: 8, picked: 0, playing: None }
    }
}

impl Variants {
    pub(super) fn forget(&mut self) {
        (self.picked, self.playing) = (0, None);
    }
}

/// Variants of the pad's settings, to hear and to keep one.
pub(super) fn variants(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let r = pages::top(ui, cx, view, r, &format!("Mutate  ·  {}", cx.name(cx.pad)));
    if !cx.loaded(cx.pad) {
        ui.painter().text(r.min + vec2(0.0, 20.0), Align2::LEFT_CENTER, tr("Load a sample to vary its sound."), style::font(13.0), DIM);
        return;
    }
    let help = tr(
        "Click a variant to hear it on this pad, then Apply to keep it. Variant 0 is how the pad is now, to compare. Only settings change, never the sample, and it can be undone.",
    );
    style::fit(ui.painter(), Rect::from_min_size(r.min, vec2(r.width(), 34.0)), egui::Align::Min, help, style::font(12.5), DIM, 2);
    let part = |y: f32, x: f32, wide: f32| Rect::from_min_size(r.min + vec2(x, y), vec2(wide, 30.0));
    let v = &mut view.variants;
    let reverb = cx.v("rv_type") >= 0.5;
    let how = &mut v.how;
    let before = *how;
    for (i, (on, name, can)) in [
        (&mut how.pitch, "Pitch", true),
        (&mut how.pan, "Pan", true),
        (&mut how.gain, "Volume", true),
        (&mut how.attack, "Attack", true),
        (&mut how.eq, "EQ", true),
        (&mut how.reverb, "Reverb", reverb),
    ]
    .into_iter()
    .enumerate()
    {
        if style::button(ui, part(47.0, i as f32 * 102.0, 96.0), tr(name), Look::Glass, Some(*on && can), can).clicked() {
            *on = !*on;
        }
    }
    let counts = [4, 8, 12, 16];
    let names = counts.map(|n| crate::localized_format!("{n} variants", n = n));
    let now = counts.iter().position(|n| *n == v.count);
    if let Some(i) = style::combo(ui, part(47.0, 622.0, 150.0), tr("Variants"), Look::Glass, now, &names) {
        v.count = counts[i];
    }
    let said = format!("{:.0} %", v.how.amount * 100.0);
    if let Some(n) = line(ui, part(87.0, 0.0, 440.0), 70.0, (tr("Amount"), &said), &mut v.how.amount) {
        v.how.amount = (n / 100.0).clamp(0.0, 1.0);
    }
    if style::button(ui, part(87.0, 454.0, 260.0), tr("New Variants"), Look::Glass, None, true).clicked() {
        v.seed = v.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (v.picked, v.playing) = (0, None);
    }
    if v.how != before {
        (v.picked, v.playing) = (0, None);
    }
    let base = soundcraft_engine::cmd::daft_mug::mutate_values(cx.ins, cx.pad);
    let mut all = make_variants(&base, &v.how, PADS, v.seed);
    all.truncate(v.count);
    let grid = Rect::from_min_max(r.min + vec2(0.0, 130.0), r.max - vec2(0.0, 92.0));
    cards(app, ui, cx, view, (grid, &all, reverb));
    let v = &mut view.variants;
    let low = grid.bottom() + 38.0;
    let key = |x: f32, wide: f32| Rect::from_min_size(pos2(r.left() + x, low), vec2(wide, 38.0));
    if style::button(ui, key(0.0, 270.0), tr("Apply the Chosen Variant"), Look::Glass, None, v.picked > 0).clicked() {
        let h = v.how;
        let p = json!({"seed": v.seed, "variant": v.picked, "amount": h.amount, "pitch": h.pitch, "pan": h.pan, "gain": h.gain,
            "attack": h.attack, "eq": h.eq, "reverb": h.reverb});
        if pad_command(app, cx, "mix.pad_mutate", cx.pad, p) {
            app.ui.say(tr("The variant is on the pad. It can be undone.").to_owned());
        }
        (v.picked, v.playing) = (0, None);
        if let Some(live) = &cx.live {
            live.preview_variant(cx.pad, None);
        }
    }
    let done = app.engine.undo_label() == Some("Mutate Pad");
    if style::button(ui, key(280.0, 300.0), tr("Undo (back to the settings before)"), Look::Glass, None, done).clicked() {
        let _ = app.run("edit.undo", json!({}));
    }
}

/// One card for each variant, with what it is made of.
fn cards(app: &mut SoundApp, ui: &Ui, cx: &Cx<'_>, view: &mut View, (grid, all, reverb): (Rect, &[MutateValues], bool)) {
    let rows = all.len().div_ceil(4).max(1);
    let size = vec2(grid.width() / 4.0, (grid.height() / rows as f32).min(150.0));
    let v = &mut view.variants;
    if v.playing.is_some_and(|(_, until)| app.uptime > until) && cx.live.as_ref().is_none_or(|l| l.pad(cx.pad).0 == 0) {
        v.playing = None;
        if let Some(live) = &cx.live {
            live.preview_variant(cx.pad, None);
        }
    }
    for (i, values) in all.iter().enumerate() {
        let at = Rect::from_min_size(grid.min + vec2((i % 4) as f32 * size.x, (i / 4) as f32 * size.y), size).shrink(3.0);
        let resp = ui.interact(at, ui.scope_id().with(("daft_variant", i)), Sense::click());
        let name = if i == 0 { tr("0 · Original").to_string() } else { crate::localized_format!("Variant {n}", n = i) };
        let (on, playing) = (v.picked == i, v.playing.is_some_and(|(p, _)| p == i));
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &name));
        let p = ui.painter();
        style::glass(p, at, 12.0, CYAN, if on { 0.8 } else { 0.0 }, if resp.hovered() { 1.2 } else { 0.8 });
        let ink = if playing {
            GREEN
        } else if on {
            CYAN
        } else {
            VIOLET.lerp_to_gamma(DIM, 0.6)
        };
        p.text(at.min + vec2(10.0, 15.0), Align2::LEFT_CENTER, &name, style::strong(13.0), ink);
        let e = values.eq_db;
        let mut text = format!(
            "Pitch {:+.2} st\nPan {}\nAttack {:.1} ms\nVolume {:.1} dB\nEQ {:.1} / {:.1} / {:.1} / {:.1}",
            values.pitch,
            crate::widgets::pan_text(values.pan),
            values.attack_ms,
            values.gain_db,
            e[0],
            e[1],
            e[2],
            e[3]
        );
        if reverb {
            text.push_str(&format!("\n{} {:.0} %", tr("Reverb"), values.reverb * 100.0));
        }
        let room = Rect::from_min_max(at.min + vec2(10.0, 26.0), at.max - vec2(8.0, 6.0));
        let laid = p.layout(text, style::font(11.5), INK, room.width());
        p.with_clip_rect(p.clip_rect().intersect(room)).galley(room.min, laid, INK);
        crate::widgets::show_focus(p, at, &resp);
        if resp.clicked() {
            v.picked = i;
            v.playing = Some((i, app.uptime + 0.3));
            if let Some(live) = &cx.live {
                live.preview_variant(cx.pad, Some(values));
            }
            audition::tap(app, cx.tid, pads::note_of(cx, cx.pad), pads::VELOCITY);
        }
    }
}
