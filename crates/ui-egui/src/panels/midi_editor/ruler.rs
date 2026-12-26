//! The bars over the notes, in the editor's own window: a click moves the playback position there, a drag selects a range,
//! which Loop Playback repeats.

use super::{Roll, range, say_error};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, bold, regular};
use egui::{Align2, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_model::ClipId;
use soundcraft_time::TempoMap;

pub(super) const RULER_H: f32 = 22.0;

/// The session's bars and beats from `first` to `last`, ticks of the session: `(tick, bar, beat)`, the beats only where
/// they are at least `beat_px` apart. Bounded by what is in view.
pub(super) fn lines(tempo: &TempoMap, first: i64, last: i64, px_per_tick: f32, beat_px: f32) -> Vec<(i64, i64, i64)> {
    const MOST: usize = 4000;
    let mut out = Vec::new();
    let mut bar = tempo.bar_beat_at_tick(first).bar;
    while out.len() < MOST {
        let start = tempo.bar_start_tick(bar);
        if start > last {
            break;
        }
        let next = tempo.bar_start_tick(bar.saturating_add(1));
        if next <= start {
            break;
        }
        // Bars closer than a few points: every other one, every fourth…
        let mut skip = 1i64;
        while (next - start) as f32 * px_per_tick * (skip as f32) < 4.0 && skip < 1 << 20 {
            skip *= 2;
        }
        out.push((start, bar, 1));
        let beat = tempo.meter_at_tick(start).ticks_per_beat().max(1);
        if beat as f32 * px_per_tick >= beat_px {
            let beats = (1..).map(|i| (start + beat * i, i + 1)).take_while(|(t, _)| *t < next);
            out.extend(beats.map(|(t, i)| (t, bar, i)));
        }
        bar = bar.saturating_add(skip);
    }
    out.retain(|(t, ..)| (first..=last).contains(t));
    out
}

/// Every how many bars one has its number, so that the numbers don't touch.
pub(super) fn numbered(bar_width: f32) -> i64 {
    [1, 2, 4, 8, 16, 32, 64, 128].into_iter().find(|n| *n as f32 * bar_width >= 34.0).unwrap_or(256)
}

pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, cid: ClipId, r: Rect) {
    let t = Tokens::current();
    let s = app.engine.session_arc();
    let Some((_, clip)) = s.find_clip(cid) else { return };
    let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
    let resp = ui.interact(r, ui.scope_id().with(("midi-ruler", cid.0)), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, text("Bars of the clip")));
    let painter = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    painter.rect_filled(r, 0.0, t.panel_bg2);
    if let Some((a, b)) = range::ticks(app, g, cid) {
        let band = Rect::from_min_max(pos2(g.x_of(a), r.min.y), pos2(g.x_of(b), r.max.y));
        painter.rect_filled(band, 0.0, t.accent.gamma_multiply(if app.engine.session().edit.loop_playback { 0.55 } else { 0.25 }));
    }
    let (first, last) = ((g.tick_at(r.min.x) as i64).max(g.origin), g.tick_at(r.max.x) as i64);
    for (tick, bar, beat) in lines(&s.tempo, base + first, base + last, g.px_per_tick, 9.0) {
        let x = g.x_of(tick - base);
        let bar_width = s.tempo.meter_at_tick(tick).ticks_per_bar() as f32 * g.px_per_tick;
        if beat > 1 {
            painter.line_segment([pos2(x, r.max.y - 5.0), pos2(x, r.max.y)], Stroke::new(1.0, t.text_dim.gamma_multiply(0.6)));
            if bar_width >= 160.0 {
                painter.text(pos2(x + 3.0, r.max.y - 2.0), Align2::LEFT_BOTTOM, format!("{bar}.{beat}"), regular(9.0), t.text_dim);
            }
            continue;
        }
        painter.line_segment([pos2(x, r.min.y + 4.0), pos2(x, r.max.y)], Stroke::new(1.0, t.text_dim));
        if bar.rem_euclid(numbered(bar_width)) == 1 % numbered(bar_width) {
            painter.text(pos2(x + 4.0, r.center().y), Align2::LEFT_CENTER, bar.to_string(), bold(11.0), t.text);
        }
    }
    let line = [r.left_bottom() - vec2(0.0, 0.5), r.right_bottom() - vec2(0.0, 0.5)];
    painter.line_segment(line, Stroke::new(1.0, t.button_border));
    let tick = |p: egui::Pos2| g.snap(g.tick_at(p.x)).clamp(0, g.len_ticks);
    if resp.dragged_by(egui::PointerButton::Primary)
        && let (Some(from), Some(p)) = (ui.input(|i| i.pointer.press_origin()), resp.interact_pointer_pos())
    {
        let (a, b) = (tick(from), tick(p));
        if a != b && range::ticks(app, g, cid) != Some((a.min(b), a.max(b))) {
            range::select(app, cid, a.min(b), a.max(b));
        }
    } else if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let there = g.snap(g.tick_at(p.x)).max(g.origin);
        let at = s.tempo.tick_to_samples((base + there).max(0), s.sample_rate);
        let moved = app.run("transport.locate", json!({"at": at}));
        say_error(app, moved);
        // The insertion point stays in this clip, so that it goes on being the one edited.
        if (0..g.len_ticks).contains(&there) && !app.midi.others.any_shown() {
            range::select(app, cid, there, there);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lines_are_the_sessions_bars_and_beats_in_view() {
        let tempo = TempoMap::default();
        let beat = soundcraft_time::TICKS_PER_QUARTER;
        let all = lines(&tempo, beat, beat * 9, 0.1, 9.0);
        assert_eq!(all.first(), Some(&(beat, 1, 2)));
        assert!(all.contains(&(beat * 4, 2, 1)) && all.contains(&(beat * 8, 3, 1)));
        assert!(lines(&tempo, 0, beat * 9, 0.001, 9.0).iter().all(|l| l.2 == 1), "beats too close are left out");
        assert!(lines(&tempo, 0, beat * 4_000_000, 1e-6, 9.0).len() <= 4000);
    }
}
