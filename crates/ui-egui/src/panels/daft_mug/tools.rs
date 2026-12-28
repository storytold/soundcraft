//! Cutting the pad's sample into slices, and variants of its sound.

use super::style::{self, DIM, INK, heading};
use super::{Cx, View, pad_command, pads};
use crate::SoundApp;
use crate::localization::text as tr;
use crate::panels::midi_editor::audition;
use egui::{Align2, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_dsp::plugins::daft_mug::PADS;
use soundcraft_dsp::plugins::daft_mug::tools::{Mutation, Slicing, variants as make_variants};
use std::sync::Arc;

/// How the sample is to be cut, and where that is.
pub(super) struct Slices {
    even: bool,
    sensitivity: f32,
    min_ms: f32,
    parts: usize,
    to: usize,
    /// The starts, from 0 to 1, for the sample and settings they were found with.
    found: Option<(usize, String, Vec<f32>)>,
    /// They were moved, added or taken away by hand.
    by_hand: bool,
    /// When the slice that is being heard is no longer: the next hit is the pad's own.
    until: Option<f64>,
}

impl Default for Slices {
    fn default() -> Self {
        Self { even: false, sensitivity: 0.5, min_ms: 60.0, parts: 8, to: 0, found: None, by_hand: false, until: None }
    }
}

impl Slices {
    pub(super) fn forget(&mut self) {
        self.found = None;
        self.by_hand = false;
    }

    /// Finds the slices again when the sample or a setting changed.
    fn update(&mut self, cx: &Cx<'_>) {
        let Some(audio) = &cx.audio else { return self.forget() };
        let sample = Arc::as_ptr(audio) as usize;
        let key = format!("{} {:.3} {:.0} {} {}", self.even, self.sensitivity, self.min_ms, self.parts, self.to);
        if self.found.as_ref().is_some_and(|(s, k, _)| *s == sample && *k == key) {
            return;
        }
        let how = if self.even { Slicing::Even(self.parts) } else { Slicing::Hits { sensitivity: self.sensitivity, min_ms: self.min_ms } };
        let l = audio.channel(0).unwrap_or_default();
        let r = audio.channel(1).unwrap_or(l);
        let starts = soundcraft_dsp::plugins::daft_mug::tools::slices(l, r, f64::from(audio.buffer.sample_rate), how, PADS - self.to);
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

pub(super) fn slices(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View) {
    let s = &mut view.slices;
    if cx.audio.is_none() {
        ui.label(egui::RichText::new(tr("Load a sample to cut it.")).color(DIM));
        return;
    }
    ui.horizontal(|ui| {
        ui.radio_value(&mut s.even, false, tr("At the hits"));
        ui.radio_value(&mut s.even, true, tr("Equal parts"));
    });
    if s.even {
        ui.horizontal(|ui| {
            let label = ui.label(tr("Parts"));
            ui.add(egui::Slider::new(&mut s.parts, 1..=PADS)).labelled_by(label.id);
        });
    } else {
        egui::Grid::new("daft_slices").num_columns(2).show(ui, |ui| {
            let label = ui.label(tr("Sensitivity"));
            ui.add(egui::Slider::new(&mut s.sensitivity, 0.0..=1.0).custom_formatter(|v, _| format!("{:.0} %", v * 100.0))).labelled_by(label.id);
            ui.end_row();
            let label = ui.label(tr("Shortest slice"));
            ui.add(egui::Slider::new(&mut s.min_ms, 20.0..=500.0).suffix(" ms").max_decimals(0)).labelled_by(label.id);
            ui.end_row();
        });
    }
    ui.horizontal(|ui| {
        let label = ui.label(tr("From pad"));
        let mut to = s.to + 1;
        if ui.add(egui::DragValue::new(&mut to).range(1..=PADS)).labelled_by(label.id).changed() {
            s.to = to - 1;
        }
    });
    let count = s.starts().len();
    ui.add_space(6.0);
    let last = (s.to + count).min(PADS);
    let label = crate::localized_format!("Cut into {n} slices, on pads {first} to {last}", n = count, first = s.to + 1, last = last);
    if ui.add_enabled(count > 0, egui::Button::new(egui::RichText::new(label).strong()).fill(style::VIOLET)).clicked() {
        let points: Vec<f32> = s.starts().iter().map(|p| p.min(0.999_999)).collect();
        if pad_command(app, cx, "mix.pad_slice", cx.pad, json!({"to": s.to + 1, "points": points})) {
            app.ui.say(crate::localized_format!("{n} slices on the pads", n = count));
        }
    }
    ui.add_space(4.0);
    let help =
        tr("On the waveform: click a slice to hear it, drag a cut to move it, double-click to add one or take it away. The sample stays as it is.");
    ui.label(egui::RichText::new(help).small().color(DIM));
}

/// The cuts over the waveform, and what the pointer does to them.
pub(super) fn draw_slices(app: &mut SoundApp, ui: &Ui, cx: &Cx<'_>, view: &mut View, r: Rect, resp: &egui::Response) {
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
    let hovered = resp.hover_pos().and_then(|h| view.slices.at(place(h)));
    for (i, start) in view.slices.starts().iter().enumerate() {
        let end = view.slices.starts().get(i + 1).copied().unwrap_or(1.0);
        let part = Rect::from_x_y_ranges(x(*start)..=x(end), r.y_range());
        if hovered.is_some_and(|(h, _)| h == i) {
            p.rect_filled(part, 0.0, Color32::from_white_alpha(22));
        }
        p.vline(x(*start), r.y_range(), Stroke::new(1.5, style::AMBER));
        p.text(part.left_top() + vec2(4.0, 3.0), Align2::LEFT_TOP, view.slices.to + i + 1, crate::theme::bold(10.0), style::AMBER);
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
    } else if resp.double_clicked() {
        let (taken, room) = (near(&view.slices, at), view.slices.starts().len() < PADS - view.slices.to);
        if let Some(starts) = view.slices.starts_mut() {
            match taken {
                Some(i) if starts.len() > 1 => {
                    starts.remove(i);
                }
                Some(_) => {}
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
        audition::tap(app, cx.tid, pads::note_of(cx, cx.pad), 100);
    }
}

/// The variants on offer.
pub(super) struct Variants {
    seed: u32,
    how: Mutation,
    picked: Option<usize>,
}

impl Default for Variants {
    fn default() -> Self {
        Self { seed: 1, how: Mutation::default(), picked: None }
    }
}

impl Variants {
    pub(super) fn forget(&mut self) {
        self.picked = None;
    }
}

pub(super) fn variants(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View) {
    let v = &mut view.variants;
    if !cx.loaded(cx.pad) {
        ui.label(egui::RichText::new(tr("Load a sample to vary its sound.")).color(DIM));
        return;
    }
    ui.horizontal(|ui| {
        let label = ui.label(tr("Amount"));
        ui.add(egui::Slider::new(&mut v.how.amount, 0.0..=1.0).custom_formatter(|v, _| format!("{:.0} %", v * 100.0))).labelled_by(label.id);
        if ui.button(tr("New Variants")).clicked() {
            v.seed = v.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            v.picked = None;
        }
    });
    ui.horizontal_wrapped(|ui| {
        let how = &mut v.how;
        for (on, name) in [
            (&mut how.pitch, "Pitch"),
            (&mut how.pan, "Pan"),
            (&mut how.gain, "Volume"),
            (&mut how.attack, "Attack"),
            (&mut how.eq, "EQ"),
            (&mut how.reverb, "Reverb"),
        ] {
            crate::widgets::checkbox(ui, on, tr(name));
        }
    });
    let base = soundcraft_engine::cmd::daft_mug::mutate_values(cx.ins, cx.pad);
    let all = make_variants(&base, &v.how, PADS, v.seed);
    ui.add_space(4.0);
    let mut struck = None;
    egui::Grid::new("daft_variants").spacing(vec2(6.0, 6.0)).show(ui, |ui| {
        for (i, values) in all.iter().enumerate() {
            let (r, resp) = ui.allocate_exact_size(vec2(96.0, 34.0), Sense::click());
            let name = if i == 0 { tr("As it is").to_string() } else { crate::localized_format!("Variant {n}", n = i) };
            let on = v.picked == Some(i);
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &name));
            let p = ui.painter();
            p.rect_filled(r, 6.0, if on { style::VIOLET } else { Color32::from_black_alpha(150) });
            p.text(pos2(r.left() + 8.0, r.top() + 10.0), Align2::LEFT_CENTER, &name, style::font(11.0), INK);
            let detail = format!("{:+.1} st  {}", values.pitch - base.pitch, crate::widgets::pan_text(values.pan));
            p.text(pos2(r.left() + 8.0, r.bottom() - 9.0), Align2::LEFT_CENTER, detail, style::font(9.5), DIM);
            crate::widgets::show_focus(p, r, &resp);
            if resp.clicked() {
                struck = Some(i);
            }
            if i % 4 == 3 {
                ui.end_row();
            }
        }
    });
    if let Some(i) = struck {
        v.picked = Some(i);
        if let (Some(live), Some(values)) = (&cx.live, all.get(i)) {
            live.preview_variant(cx.pad, Some(values));
        }
        audition::tap(app, cx.tid, pads::note_of(cx, cx.pad), 100);
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let picked = v.picked;
        if ui.add_enabled(picked.is_some_and(|p| p > 0), egui::Button::new(tr("Keep This Variant")).fill(style::VIOLET)).clicked()
            && let Some(variant) = picked
        {
            let h = v.how;
            let p = json!({"seed": v.seed, "variant": variant, "amount": h.amount, "pitch": h.pitch, "pan": h.pan, "gain": h.gain,
                "attack": h.attack, "eq": h.eq, "reverb": h.reverb});
            pad_command(app, cx, "mix.pad_mutate", cx.pad, p);
            v.picked = None;
            if let Some(live) = &cx.live {
                live.preview_variant(cx.pad, None);
            }
        }
    });
    heading(ui, "");
    ui.label(egui::RichText::new(tr("Click a variant to hear it. The pad changes only when you keep one.")).small().color(DIM));
}
