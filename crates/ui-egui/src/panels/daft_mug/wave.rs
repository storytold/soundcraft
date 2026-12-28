//! The pad's sample: its waveform with the part that plays, its fades, its loop and its slices.

use super::style::{self, CYAN, DIM, INK};
use super::{Cx, Tab, View, pads};
use crate::SoundApp;
use crate::localization::text as tr;
use egui::{Align2, Color32, CursorIcon, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_dsp::plugins::daft_mug::pad_param;

/// What the pointer took hold of.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Held {
    Start,
    End,
    Loop,
}

impl Held {
    fn param(self) -> &'static str {
        match self {
            Held::Start => "start",
            Held::End => "end",
            Held::Loop => "loopstart",
        }
    }
}

pub(super) fn strip(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let resp = ui.interact(r, ui.scope_id().with(("daft_wave", cx.pad)), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tr("Waveform")));
    let p = ui.painter_at(r);
    p.rect_filled(r, 6.0, Color32::from_black_alpha(165));
    let Some(audio) = &cx.audio else {
        p.text(r.center(), Align2::CENTER_CENTER, tr("Drop an audio file here"), style::font(12.0), DIM);
        return;
    };
    let tint = cx.tint(cx.pad);
    let x = |at: f32| egui::lerp(r.x_range(), at.clamp(0.0, 1.0));
    let (start, end) = (cx.v("start").min(cx.v("end")), cx.v("start").max(cx.v("end")));
    p.rect_filled(Rect::from_x_y_ranges(x(start)..=x(end), r.y_range()), 0.0, tint.gamma_multiply(0.16));
    crate::sampler_window::waveform(&p, r.shrink2(vec2(0.0, 6.0)), audio, audio.frames().max(1), tint.lerp_to_gamma(INK, 0.35));
    let shade = Color32::from_black_alpha(150);
    p.rect_filled(r.with_max_x(x(start)), 0.0, shade);
    p.rect_filled(r.with_min_x(x(end)), 0.0, shade);
    let secs = audio.frames() as f32 / audio.buffer.sample_rate.max(1) as f32;
    fades(&p, cx, r, (x(start), x(end)), secs);
    let looping = cx.v("mode").round() == 3.0;
    let loop_at = start + (end - start) * cx.v("loopstart");
    if view.tab == Tab::Slices {
        super::tools::draw_slices(app, ui, cx, view, r, &resp);
    } else {
        for (at, colour, tag, shown) in [(start, CYAN, "D", true), (end, CYAN, "F", true), (loop_at, style::AMBER, "B", looping)] {
            if shown {
                marker(&p, r, x(at), colour, tag);
            }
        }
        drag(app, ui, cx, r, &resp, (start, end, looping.then_some(loop_at)));
    }
    if let Some(at) = cx.live.as_ref().and_then(|l| l.pad(cx.pad).1) {
        p.line_segment([pos2(x(at), r.top()), pos2(x(at), r.bottom())], Stroke::new(1.5, Color32::WHITE));
    }
    let info = format!("{secs:.2} s · {:.1} kHz", audio.buffer.sample_rate as f32 / 1000.0);
    p.text(r.right_bottom() - vec2(6.0, 4.0), Align2::RIGHT_BOTTOM, info, style::font(10.0), DIM);
    p.rect_stroke(r, 6.0, Stroke::new(1.0, Color32::from_white_alpha(40)), StrokeKind::Inside);
}

/// The slopes of the fades over the part that plays.
fn fades(p: &egui::Painter, cx: &Cx<'_>, r: Rect, (left, right): (f32, f32), secs: f32) {
    let wide = |ms: f32| (ms * 0.001 / secs.max(1.0e-3) * r.width()).min(right - left);
    let line = Stroke::new(1.3, INK.gamma_multiply(0.8));
    // Backwards, the sample begins at its end.
    let back = cx.v("reverse") >= 0.5;
    let (first, last) = if back { (cx.v("fadeout"), cx.v("fadein")) } else { (cx.v("fadein"), cx.v("fadeout")) };
    if first > 0.0 {
        p.line_segment([pos2(left, r.bottom()), pos2(left + wide(first), r.top())], line);
    }
    if last > 0.0 {
        p.line_segment([pos2(right - wide(last), r.top()), pos2(right, r.bottom())], line);
    }
}

fn marker(p: &egui::Painter, r: Rect, x: f32, colour: Color32, tag: &str) {
    p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(1.5, colour));
    let flag = Rect::from_min_size(pos2((x - 6.0).clamp(r.left(), r.right() - 12.0), r.top()), vec2(12.0, 12.0));
    p.rect_filled(flag, 2.0, colour);
    p.text(flag.center(), Align2::CENTER_CENTER, tag, style::font(9.0), Color32::BLACK);
}

/// Moves the start, the end or the loop by its line; a click elsewhere plays the pad.
fn drag(app: &mut SoundApp, ui: &Ui, cx: &Cx<'_>, r: Rect, resp: &egui::Response, (start, end, loop_at): (f32, f32, Option<f32>)) {
    let id = resp.id.with("held");
    let x = |at: f32| egui::lerp(r.x_range(), at);
    let near = |at: egui::Pos2| {
        let all = [Some((Held::Start, start)), Some((Held::End, end)), loop_at.map(|l| (Held::Loop, l))];
        let close = all.into_iter().flatten().map(|(h, v)| (h, (x(v) - at.x).abs())).filter(|(_, d)| *d <= 9.0);
        close.min_by(|a, b| a.1.total_cmp(&b.1)).map(|(h, _)| h)
    };
    if resp.hover_pos().and_then(near).is_some() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    if resp.drag_started() {
        let held = ui.input(|i| i.pointer.press_origin()).and_then(near);
        ui.data_mut(|d| d.insert_temp(id, held));
    }
    let held = ui.data(|d| d.get_temp::<Option<Held>>(id)).flatten();
    if resp.dragged()
        && let (Some(held), Some(at)) = (held, resp.interact_pointer_pos())
    {
        let at = ((at.x - r.left()) / r.width()).clamp(0.0, 1.0);
        let value = match held {
            Held::Start => at.min(end - 0.001),
            Held::End => at.max(start + 0.001),
            Held::Loop => (at - start) / (end - start).max(1.0e-4),
        };
        // A sample turned round is still set by its ends.
        let what = match held {
            Held::Start if cx.v("start") > cx.v("end") => "end",
            Held::End if cx.v("start") > cx.v("end") => "start",
            other => other.param(),
        };
        if let Some(p) = pad_param(cx.pad, what) {
            let _ = app.engine.execute_merged(
                "mix.instrument_param",
                &json!({"track": cx.tid.0, "param": p.id, "value": value}),
                &format!("instrument_param:{}:{}", cx.tid.0, p.id),
            );
        }
    }
    if resp.drag_stopped() {
        ui.data_mut(|d| d.remove::<Option<Held>>(id));
    }
    if resp.clicked() {
        super::super::midi_editor::audition::tap(app, cx.tid, pads::note_of(cx, cx.pad), 100);
    }
}
