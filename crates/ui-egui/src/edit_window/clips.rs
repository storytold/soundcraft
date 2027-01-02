use super::drag::fade_drag_preview;
use super::input::{clip_gain_icon, near_fade_midpoint};
use super::layout::{sample_at, x_of};
use super::{
    Align2, Clip, ClipContent, Color32, CornerRadius, Gesture, GridValue, NoteValue, Pos2, Range, Rect, Samples, Session, Shape, SoundApp, Stroke,
    StrokeKind, TimeFormat, Tokens, Tool, Track, bold, clip_colors, pos2, regular, vec2,
};
use crate::spot::recorded_at;
use crate::theme::selected_body_over;
use crate::waveform::{self, WavePaint};
use crate::waveform_appearance::{GridStyle, WaveformStyle};
use soundcraft_time::{FrameRate, GridScale, SampleRate, Timecode};
use std::borrow::Borrow;
use std::sync::Arc;

/// The outline of the Strip Silence rectangles.
pub fn strip_silence_stroke() -> Stroke {
    Stroke::new(1.5, Tokens::current().accent)
}

/// The Strip Silence rectangles on one lane, while the Strip Silence window is open: one around each
/// range Strip keeps.
pub(super) fn draw_strip_silence(painter: &egui::Painter, s: &Session, tl: Rect, lane: Rect, ranges: &[Range]) {
    let stroke = strip_silence_stroke();
    for r in ranges {
        let x0 = x_of(s, tl, r.start).max(lane.min.x);
        let x1 = x_of(s, tl, r.end).min(lane.max.x);
        if x1 > x0 {
            let rect = Rect::from_min_max(pos2(x0, lane.min.y + 1.0), pos2(x1, lane.max.y - 1.0));
            painter.rect(rect, 0.0, stroke.color.gamma_multiply(0.12), stroke, StrokeKind::Inside);
        }
    }
}

/// Grid positions computed once for the current viewport and shared by all visible lanes.
#[derive(Default)]
pub(super) struct GridLines {
    bars: Vec<f32>,
    grid: Vec<f32>,
    custom_color: Option<Color32>,
}

impl GridLines {
    /// Collect and project visible lines before drawing any lanes in this frame.
    pub(super) fn new(s: &Session, tl: Rect, custom_color: Option<Color32>) -> Self {
        let mut lines = Self { custom_color, ..Self::default() };
        let view = Range::new(sample_at(s, tl, tl.min.x).max(0), sample_at(s, tl, tl.max.x));
        let sr = s.sample_rate;
        // Bar lines always; grid lines when enabled and dense enough.
        let bar = GridValue::Note { value: NoteValue::Bar, dotted: false, triplet: false };
        let bar_px = bar.step_samples(view.start, sr, &s.tempo, s.frame_rate) as f64 / s.edit.zoom.samples_per_px;
        let mut bars = if bar_px > 6.0 { bar.lines(view.start, view.end, sr, &s.tempo, s.frame_rate, 600) } else { Vec::new() };
        bars.sort_unstable();
        lines.bars = bars.iter().map(|&at| x_of(s, tl, at)).collect();
        if s.edit.grid_lines {
            let visible_columns = tl.width().ceil().clamp(1.0, 16_384.0) as usize;
            lines.grid =
                visible_grid(s, view, visible_columns).into_iter().filter(|at| bars.binary_search(at).is_err()).map(|at| x_of(s, tl, at)).collect();
        }
        lines.grid.sort_unstable_by(f32::total_cmp);
        lines
    }

    /// Paint one grid over the clip bodies, with disjoint scissor rectangles for the two opacities.
    pub(super) fn draw(&self, painter: &egui::Painter, lane: Rect, clips: &[(f32, f32)], style: Option<GridStyle>, backdrop: Color32, on_clips: f32) {
        let body = lane.shrink2(vec2(0.0, 1.0));
        let visible = body.intersect(painter.clip_rect());
        let split = on_clips < 1.0 && !clips.is_empty() && visible.is_positive();
        let empty = if split { super::tracks::spans_beside((visible.min.x, visible.max.x), clips.iter().copied()) } else { Vec::new() };
        let t = Tokens::current();
        let layers = [(&self.bars, t.bar_line, true), (&self.grid, t.grid_line, false)];
        for (positions, color, bar) in layers {
            let veil = grid_veil(color, t.playlist_bg);
            let stroke = if let Some(color) = self.custom_color {
                let (opacity, width) =
                    style.map_or((1.0, 1.0), |style| if bar { (style.bars, style.bar_width) } else { (style.subdivisions, style.subdivision_width) });
                Stroke::new(width, color.gamma_multiply(0.5 * opacity))
            } else {
                style.map_or(Stroke::new(1.0, veil), |style| {
                    let (opacity, width) = if bar { (style.bars, style.bar_width) } else { (style.subdivisions, style.subdivision_width) };
                    let scaled = veil.gamma_multiply(opacity);
                    // If the timeline tint and line nearly match, use the stronger neutral at the chosen opacity.
                    let visible = crate::theme::composite(scaled, backdrop);
                    let strongest =
                        if crate::theme::contrast_ratio(Color32::BLACK, backdrop) >= crate::theme::contrast_ratio(Color32::WHITE, backdrop) {
                            Color32::BLACK
                        } else {
                            Color32::WHITE
                        };
                    let minimum = strongest.gamma_multiply(0.5 * opacity);
                    let ink = if crate::theme::contrast_ratio(visible, backdrop) < 1.04 { minimum } else { scaled };
                    Stroke::new(width, ink)
                })
            };
            if stroke.is_empty() {
                continue;
            }
            let draw = |area: Rect, stroke: Stroke| {
                let area = area.intersect(painter.clip_rect());
                if !area.is_positive() || stroke.is_empty() {
                    return;
                }
                let p = painter.with_clip_rect(area);
                let reach = stroke.width * 0.5 + 1.0 / p.pixels_per_point();
                let first = positions.partition_point(|&x| x < area.min.x - reach);
                let last = positions.partition_point(|&x| x <= area.max.x + reach);
                for &x in &positions[first..last] {
                    p.line_segment([pos2(x, lane.min.y), pos2(x, lane.max.y)], stroke);
                }
            };
            if !split {
                draw(lane, stroke);
                continue;
            }
            for (min, max) in [(lane.min.y, body.min.y), (body.max.y, lane.max.y)] {
                draw(Rect::from_x_y_ranges(lane.x_range(), min..=max), stroke);
            }
            let inside = Stroke::new(stroke.width, stroke.color.gamma_multiply(on_clips));
            let mut x = visible.min.x;
            for (left, right) in empty.iter().copied().chain(std::iter::once((visible.max.x, visible.max.x))) {
                draw(Rect::from_x_y_ranges(x..=left, visible.y_range()), inside);
                draw(Rect::from_x_y_ranges(left..=right, visible.y_range()), stroke);
                x = right;
            }
        }
    }
}

/// Narrowest spacing, in points, at which Grid lines are drawn.
pub(super) const GRID_MIN_PX: f64 = 7.0;
/// Spacings, in seconds, for a Grid still too dense at its largest value of its kind.
const COARSE_SECONDS: [f64; 13] = [1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0];

/// Grid lines across `view`, at most `max`. A Grid too dense to draw shows the nearest coarser spacing
/// that is not, so a Grid stays visible at every zoom: larger plain values of the same kind, then
/// every 2nd, 4th, 8th… bar for a musical Grid, every 2nd, 4th… foot for Feet+Frames, every 2nd,
/// 4th… timecode second for Timecode, or whole seconds otherwise. A coarser spacing is used only if
/// every gap between its lines is wide enough.
pub(super) fn visible_grid(s: &Session, view: Range, max: usize) -> Vec<Samples> {
    let (sr, map, rate, spp) = (s.sample_rate, &s.tempo, s.frame_rate, s.edit.zoom.samples_per_px.max(0.01));
    let wide = |g: GridValue| g.step_samples(view.start, sr, map, rate) as f64 / spp > GRID_MIN_PX;
    let grid = s.edit.grid;
    if s.edit.grid_clips_markers || wide(grid) {
        return s.grid_lines(view.start, view.end, max);
    }
    // The Session's own Grid origin: Timecode lines count from the session's timecode start.
    let origin = if grid.scale() == GridScale::Timecode { s.timecode_start } else { 0 };
    let lines_up_to = |g: GridValue, max: usize| match g {
        GridValue::FeetFrames(v) => v.lines(view.start, view.end, sr, rate, s.feet_frames_start(), max),
        _ => g
            .lines(view.start.saturating_add(origin), view.end.saturating_add(origin), sr, map, rate, max)
            .into_iter()
            .map(|at| at.saturating_sub(origin))
            .collect(),
    };
    let lines = |g: GridValue| lines_up_to(g, max);
    // Dotted and triplet lines restart at each bar, so their gaps are uneven: step through plain values.
    let mut g = match grid {
        GridValue::Note { value, .. } => GridValue::Note { value, dotted: false, triplet: false },
        g => g,
    };
    loop {
        // A musical value's step at the view's start can be a short bar before a tempo change while
        // the lines actually drawn are far enough apart, so when the quick check fails it is judged
        // by its first two visible lines; any narrow gap still fails the full check below.
        if wide(g) || (g.scale() == GridScale::BarsBeats && spaced(&lines_up_to(g, 2), spp)) {
            let candidate = lines(g);
            if spaced(&candidate, spp) {
                return candidate;
            }
        }
        let up = g.stepped(true);
        if up == g {
            break;
        }
        g = up;
    }
    match grid {
        GridValue::Note { .. } => {
            let at_start = map.bar_beat_at_tick(map.samples_to_ticks(view.start, sr)).bar;
            let bar_start = |b| map.tick_to_samples(map.bar_start_tick(b), sr);
            every_nth(view, max, spp, map.bar_beat_at_tick(0).bar, at_start, bar_start)
        }
        GridValue::FeetFrames(_) => {
            // Foot `i` starts at frame 16 i less the counter's frame origin, so the feet count from
            // the same origin as the ruler's labels (the lines need not sit on the ruler's ticks).
            let ff_origin = s.feet_frames_start();
            let (num, den) = rate.rational();
            let frame = (i128::from(view.start) * i128::from(num)).div_euclid((i128::from(sr.hz()) * i128::from(den)).max(1));
            let foot = (frame + i128::from(ff_origin)).div_euclid(16);
            let at_start = i64::try_from(foot).unwrap_or(if foot < 0 { i64::MIN } else { i64::MAX });
            let foot_start = |i: i64| rate.samples_at_frame(i.saturating_mul(16).saturating_sub(ff_origin), sr);
            every_nth(view, max, spp, 0, at_start, foot_start)
        }
        GridValue::Timecode(_) | GridValue::Frames(_) => {
            // Whole timecode seconds, every 2nd, 4th… counted from timecode zero, the same origin as
            // the ruler's labels (the lines need not sit on the ruler's ticks).
            // Second `k` is the label k seconds after zero, mapped to its frame and sample exactly,
            // and the index at the view's start is read from the label there, so nothing is divided
            // by a rounded second and late positions do not drift at fractional rates.
            let line = |k: i64| rate.samples_at_frame(timecode_second_frame(k, rate), sr).saturating_sub(origin);
            every_nth(view, max, spp, 0, timecode_second_at(view.start, line, rate, sr, origin), line)
        }
        _ => COARSE_SECONDS.iter().map(|&sec| GridValue::Seconds(sec)).filter(|g| wide(*g)).map(lines).find(|l| spaced(l, spp)).unwrap_or_default(),
    }
}

/// The frame at which timecode second `k` (counted from timecode zero, negative before it) begins:
/// its label with zero frames, or the first label of a drop-frame minute that skips frames 0 and 1
/// (0 to 3 at 59.94).
///
/// This and [`timecode_second_at`] repeat craft-time's drop-frame second rule, which is private
/// there; they should move into craft-time once it offers a public second-to-line mapping.
fn timecode_second_frame(k: i64, rate: FrameRate) -> i64 {
    let seconds = k.unsigned_abs();
    let minutes = seconds / 60;
    let dropped = rate.is_drop() && seconds.is_multiple_of(60) && !minutes.is_multiple_of(10);
    Timecode {
        negative: k < 0,
        hours: i64::try_from(seconds / 3600).unwrap_or(i64::MAX),
        minutes: i64::try_from(minutes % 60).unwrap_or(0),
        seconds: i64::try_from(seconds % 60).unwrap_or(0),
        frames: if dropped { if rate.nominal() >= 60 { 4 } else { 2 } } else { 0 },
    }
    .to_frames(rate)
}

/// The index of the last timecode second whose `line` is at or before `pos`, read from the timecode
/// label at `pos` and corrected by at most a step either way at a second's edge.
fn timecode_second_at(pos: Samples, line: impl Fn(i64) -> Samples, rate: FrameRate, sr: SampleRate, origin: Samples) -> i64 {
    let tc = Timecode::from_frames(rate.frames_at(pos.saturating_add(origin), sr), rate);
    let magnitude = tc.hours.saturating_mul(3600).saturating_add(tc.minutes * 60).saturating_add(tc.seconds);
    let mut k = if tc.negative { magnitude.saturating_neg() } else { magnitude };
    for _ in 0..2 {
        if line(k) > pos {
            k = k.saturating_sub(1);
        } else if line(k.saturating_add(1)) <= pos {
            k = k.saturating_add(1);
        }
    }
    k
}

/// Whether every gap between neighbouring `lines` is wider than [`GRID_MIN_PX`].
fn spaced(lines: &[Samples], spp: f64) -> bool {
    lines.windows(2).all(|pair| pair[1].saturating_sub(pair[0]) as f64 / spp > GRID_MIN_PX)
}

/// The lines at `at(i)` across `view` for every `n`th index `i` counted from `first`, with `n` the
/// smallest power of two that keeps every gap wider than [`GRID_MIN_PX`]; `at_start` is the index at
/// `view.start`. Gaps are measured, not taken from a nominal length, since bars change length with
/// the tempo; a stride is dropped at its first narrow gap, so trying the finer ones costs little.
fn every_nth(view: Range, max: usize, spp: f64, first: i64, at_start: i64, at: impl Fn(i64) -> Samples) -> Vec<Samples> {
    const LIMIT: i64 = 1 << 40;
    let mut n: i64 = 2;
    'stride: loop {
        let mut i = first.saturating_add(at_start.saturating_sub(first).div_euclid(n).saturating_mul(n));
        let mut out: Vec<Samples> = Vec::new();
        while out.len() < max {
            let line = at(i);
            if line >= view.end {
                break;
            }
            if line >= view.start {
                if n < LIMIT && out.last().is_some_and(|&last| line.saturating_sub(last) as f64 / spp <= GRID_MIN_PX) {
                    n *= 2;
                    continue 'stride;
                }
                out.push(line);
            }
            match i.checked_add(n) {
                Some(next) => i = next,
                None => break,
            }
        }
        return out;
    }
}

/// Whether clips show their name (View › Clip › Name) in a lane tall enough to carry it.
pub(super) fn clip_name_shown(s: &Session, lane: Rect) -> bool {
    lane.height() >= 40.0 && s.edit.flag("view.clip.name")
}

pub(super) fn fade_curve_points(fade: soundcraft_model::Fade, fade_in: bool, a: f32, b: f32, body: Rect, pixels_per_point: f32) -> Vec<Pos2> {
    let scale = if pixels_per_point.is_finite() { pixels_per_point.clamp(0.5, 4.0) } else { 1.0 };
    let extent = (b - a).abs().max(body.height().abs()) * scale;
    let extent = if extent.is_finite() { extent.clamp(64.0, 4096.0) } else { 64.0 };
    // A narrow fade needs fewer: the curve between two samples stays inside a box `width / segments`
    // wide, so it is never further than that from its chord. Zoomed out on an edited drum take,
    // thousands of fades are a pixel or two wide.
    let narrow = ((b - a).abs() * scale * 4.0).ceil() + 1.0;
    // Physical-pixel sampling avoids visible corners, even for steep bends.
    // Keep an exact midpoint and cap allocations for extreme zoom/clip sizes.
    let segments = (extent.min(narrow).max(2.0).ceil() as usize).div_ceil(2) * 2;
    (0..=segments)
        .map(|i| {
            let k = i as f32 / segments as f32;
            pos2(a + (b - a) * k, body.max.y - body.height() * fade.gain(if fade_in { k } else { 1.0 - k }))
        })
        .collect()
}

pub(super) fn fade_control_position(fade: soundcraft_model::Fade, a: f32, b: f32, body: Rect) -> Pos2 {
    let padding = body.height().clamp(0.0, 8.0) * 0.5;
    let y = body.max.y - body.height() * fade.gain(0.5);
    // Keep the whole handle inside the body when a bend approaches an edge.
    pos2((a + b) * 0.5, y.max(body.min.y + padding).min(body.max.y - padding))
}

fn clip_preview_fades(clip: &Clip, gesture: Option<&Gesture>) -> (soundcraft_model::Fade, soundcraft_model::Fade) {
    let (mut fade_in, mut fade_out) = (clip.fade_in, clip.fade_out);
    match gesture {
        Some(Gesture::Fade { clip: id, fade_in: side, to, .. }) if *id == clip.id => {
            if let Some(fade) = fade_drag_preview(clip, *side, *to) {
                if *side {
                    fade_in = fade;
                } else {
                    fade_out = fade;
                }
            }
        }
        Some(Gesture::FadeCurve { clip: id, fade_in: side, curvature, .. }) if *id == clip.id => {
            if *side {
                fade_in.curvature = *curvature;
            } else {
                fade_out.curvature = *curvature;
            }
        }
        _ => {}
    }
    (fade_in, fade_out)
}

/// The clip a trim drag of `clip` would leave if released now, from the same calculation the
/// release runs, so the clip follows the dragged edge and does not jump on release.
pub(super) fn trim_drag_preview(s: &Session, clip: &Clip, gesture: Option<&Gesture>) -> Option<Clip> {
    let shuffle = s.edit.edit_mode == soundcraft_model::EditMode::Shuffle;
    match gesture {
        Some(Gesture::TrimStart { clip: id, to, .. }) if *id == clip.id => {
            soundcraft_engine::edit::trimmed_clip(s, clip.id, Some((*to).min(clip.end().saturating_sub(1))), None, shuffle)
        }
        Some(Gesture::TrimEnd { clip: id, to, .. }) if *id == clip.id => {
            soundcraft_engine::edit::trimmed_clip(s, clip.id, None, Some((*to).max(clip.start.saturating_add(1))), shuffle)
        }
        _ => None,
    }
}

/// The clip of `track` a trim drag is changing, as the release would leave it, and whether it is
/// drawn over its neighbours: only in Shuffle, where an extended edge runs over the clips the
/// release will push along. Elsewhere the lane keeps its usual stacking.
pub(super) fn trim_lane_preview(app: &SoundApp, s: &Session, track: &Track) -> Option<(Clip, bool)> {
    let (Some(Gesture::TrimStart { clip, track: on, .. }) | Some(Gesture::TrimEnd { clip, track: on, .. })) = &app.gesture else {
        return None;
    };
    if *on != track.id {
        return None;
    }
    let original = track.clips().iter().find(|c| c.id == *clip)?;
    let preview = trim_drag_preview(s, original, app.gesture.as_ref())?;
    let grows = preview.start < original.start || preview.end() > original.end();
    let on_top = grows && s.edit.edit_mode == soundcraft_model::EditMode::Shuffle;
    Some((preview, on_top))
}

/// Where the pass's plan will place `len` recorded samples; the selection and Loop Record can change while it runs.
/// `bus` is for the take of a bus, which the mix has lined up already: no measured delay moves it.
pub(super) fn live_take_span(app: &SoundApp, len: Samples, bus: bool) -> Option<(Samples, Range)> {
    // A take the ASIO output's callback clock places is shown where its measured delay puts it.
    if !bus
        && app.record_alignment_pending
        && let Some(plan) = app.take_plan.as_ref().filter(|plan| plan.placement_offset != 0)
    {
        let start = plan.pass.and(plan.punch).map_or(plan.start, |loop_range| loop_range.start);
        // Measured from where the passes start: a loop take's pre-roll is skipped, as placement
        // skips it.
        let lead = plan.placement_offset.saturating_add(start.saturating_sub(plan.start));
        return soundcraft_engine::io::live_span_placed(start, lead, plan.pass, plan.crop(), len);
    }
    let (start, pass) = app.take_plan.as_ref().map_or((app.record_start, None), |plan| (plan.start, plan.pass));
    soundcraft_engine::io::live_span(start, pass, app.punch, len)
}

/// The take `track` is recording, drawn in red as it grows, as in Pro Tools.
pub(super) fn draw_live_take(app: &SoundApp, painter: &egui::Painter, s: &Session, track: &Track, tl: Rect, lane: Rect) {
    let recorders = app.recorder.iter().map(|rec| (false, rec)).chain(app.bus_recorders.iter().map(|rec| (true, rec)));
    let recording = recorders.into_iter().find_map(|(bus, rec)| Some((bus, rec.take_rate(), rec.live_take(track.id)?)));
    let Some((bus, rate, take)) = recording else { return };
    let block_len = soundcraft_playback::record::LIVE_BLOCK as f64 * s.sample_rate.as_f64() / f64::from(rate.max(1));
    let len = soundcraft_time::to_samples(take.first().map_or(0, Vec::len) as f64 * block_len);
    let Some((origin, span)) = live_take_span(app, len, bus) else { return };
    let r = Rect::from_min_max(pos2(x_of(s, tl, span.start), lane.min.y + 1.0), pos2(x_of(s, tl, span.end), lane.max.y - 1.0));
    let t = Tokens::current();
    let (body, _, wave) = clip_colors([t.rec.r(), t.rec.g(), t.rec.b()], false);
    painter.rect(r, CornerRadius::same(2), body, Stroke::new(1.0, Color32::from_rgb(10, 10, 10)), StrokeKind::Inside);
    if track.view != "blocks" {
        crate::waveform::draw_live(
            crate::waveform::Canvas { painter: &painter.with_clip_rect(r.intersect(lane)), s, tl },
            origin as f64,
            block_len,
            &take,
            r,
            wave,
        );
    }
}

/// The MIDI a record pass has recorded on `track` so far, while it records: the record clip it
/// will make, from where the pass started recording in its range (the record start or the
/// punch-in, also one made while a loop plays; an output latency earlier for a punch-in while
/// playing, as its take) to the playhead (the whole loop once the loop went
/// round), with the notes played into it; a key still down reaches the playhead. Drawn for every
/// track that records MIDI in the pass, also before anything arrived. The notes are drawn in every
/// track view but Blocks, automation views included, as for other clips. Nothing is in the session
/// until the pass stops.
pub(super) fn draw_live_midi_take(app: &SoundApp, painter: &egui::Painter, s: &Session, track: &Track, tl: Rect, lane: Rect) {
    let live = &app.midi_preview;
    let Some(take) = live.tracks.iter().find(|t| t.track == track.id) else { return };
    if live.shown.is_empty() {
        return;
    }
    let r = Rect::from_min_max(pos2(x_of(s, tl, live.shown.start), lane.min.y + 1.0), pos2(x_of(s, tl, live.shown.end), lane.max.y - 1.0));
    // Scrolled out of view: nothing to draw, and the notes are not gone through.
    if !r.intersects(painter.clip_rect()) {
        return;
    }
    let t = Tokens::current();
    let (body, _, wave) = clip_colors([t.rec.r(), t.rec.g(), t.rec.b()], false);
    painter.rect(r, CornerRadius::same(2), body, Stroke::new(1.0, Color32::from_rgb(10, 10, 10)), StrokeKind::Inside);
    if track.view != "blocks" {
        let canvas = crate::waveform::Canvas { painter: &painter.with_clip_rect(r.intersect(lane)), s, tl };
        // The notes that ended, and the keys still down up to where the pass would stop now.
        let notes: [&[soundcraft_midi::Note]; 2] = [&take.take.sequence().notes, &take.held];
        let pitches = midi_pitch_span(notes.iter().copied().flatten());
        draw_midi_notes(canvas, r, Range::new(live.start, live.shown.end), &notes, pitches, wave, (false, None));
    }
}

/// The color that draws `line` over `bg` and lets clips under it show through: near white or black for a gray line, the
/// line's own hue for a colored one. It never covers more than half of what is under it, so a strong picked color stays
/// readable over clips, and a line that is itself translucent is fainter still.
pub(crate) fn grid_veil(line: Color32, bg: Color32) -> Color32 {
    let [r, g, b, opacity] = line.to_srgba_unmultiplied();
    let channels = [(r, bg.r()), (g, bg.g()), (b, bg.b())].map(|(l, b)| (f32::from(l), f32::from(b)));
    let needed = |(l, b): (f32, f32)| if l > b { (l - b) / (255.0 - b) } else { (b - l) / b.max(1.0) };
    // The most translucent color that turns `bg` into the line.
    let alpha = channels.map(needed).into_iter().fold(0.0, f32::max);
    let strength = f32::from(opacity) / 255.0 * (0.5 / alpha.max(0.5));
    // Premultiplied: what is missing after `bg` shows through.
    let [r, g, b] = channels.map(|(l, b)| ((l - b * (1.0 - alpha)) * strength).round() as u8);
    Color32::from_rgba_premultiplied(r, g, b, (alpha * strength * 255.0).round() as u8)
}

/// What `draw_clip` draws into: the app, painter and session, and the track lane the clips sit on.
#[derive(Clone, Copy)]
pub(super) struct ClipLane<'a> {
    pub(super) app: &'a SoundApp,
    pub(super) painter: &'a egui::Painter,
    pub(super) s: &'a Session,
    pub(super) track: &'a Track,
    /// The clips of the lane being drawn, sorted by start where the playlist is: a playlist's, or
    /// during a trim drag the same with the previewed clip in place.
    pub(super) clips: &'a [&'a Clip],
    /// A clip drawn over its neighbours (a Shuffle trim's extension), which no later clip shades.
    pub(super) on_top: Option<soundcraft_model::ClipId>,
    /// Whether `clips` is sorted by start (worked out once per lane and frame).
    pub(super) sorted: bool,
    pub(super) tl: Rect,
    pub(super) lane: Rect,
    /// The lane's fill, which shows through clips drawn with transparency.
    pub(super) backdrop: Color32,
}

/// Where and in what colours one clip is drawn, shared by the parts of `draw_clip`.
#[derive(Clone, Copy)]
struct ClipGeom<'a> {
    r: Rect,
    body_r: Rect,
    vis: Rect,
    x0: f32,
    x1: f32,
    body: Color32,
    wave: Color32,
    selected: bool,
    dim: bool,
    fade_in: soundcraft_model::Fade,
    fade_out: soundcraft_model::Fade,
    prev: Option<&'a Clip>,
    /// How the clip meets its neighbours in its playlist (see [`clip_cuts`]).
    cut: ClipCut,
    /// The pitch range a MIDI clip's notes are drawn across (see [`midi_pitch_span`]).
    pitches: (i16, i16),
    /// The x span drawn in the selected colours: the whole clip when it is selected, the part the
    /// time selection covers when it covers only part, else none. Muted and dimmed clips keep
    /// their own look, so it is none for them.
    covered: Option<(f32, f32)>,
    /// The body colour of the `covered` span.
    covered_body: Color32,
}

impl ClipGeom<'_> {
    /// The clip's x spans left of, inside and right of `covered`, each with whether it is drawn
    /// in the selected colours.
    fn spans(&self) -> [(f32, f32, bool); 3] {
        let (a, b) = self.covered.unwrap_or((self.x1, self.x1));
        [(self.x0, a, false), (a, b, true), (b, self.x1, false)]
    }

    /// Draws the line through `pts` across the clip with [`mark_line`]: once per non-empty span,
    /// clipped to it, in that span's ink. The points are moved into the last shape drawn, so a
    /// clip drawn in one span clones none of them.
    fn mark_line(&self, painter: &egui::Painter, pts: Vec<Pos2>, width: f32, alpha: u8) {
        let spans = self.spans();
        let shown = |(from, to, _): &(f32, f32, bool)| to > from;
        let last = spans.iter().rposition(shown);
        let mut pts = Some(pts);
        for (i, &(from, to, selected)) in spans.iter().enumerate().filter(|(_, span)| shown(span)) {
            let p = painter.with_clip_rect(painter.clip_rect().intersect(Rect::from_x_y_ranges(from..=to, self.r.y_range())));
            let Some(line) = (if Some(i) == last { pts.take() } else { pts.clone() }) else { return };
            mark_line(&p, line, width, selected, alpha);
        }
    }
}

/// White, at a chosen alpha: the ink of lines drawn on an unselected clip body.
pub(super) fn mark_ink(alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, alpha)
}

/// The near-black core of a line drawn on a selected clip body: 3:1 on the darkest one.
pub(super) const MARK_CORE: Color32 = Color32::from_rgba_premultiplied(14, 14, 15, 220);
/// The light halo under `MARK_CORE`, so the line also reads where it crosses the selected
/// clip's near-black waveform.
pub(super) const MARK_HALO: Color32 = Color32::from_rgba_premultiplied(160, 160, 160, 160);

/// A line drawn straight on a clip body (the gain line, a fade curve). On an unselected body it
/// is white at `alpha`; on a selected one, a near-black core over a light halo one point wider on
/// each side, so it reads on the bright body and across the near-black waveform alike.
fn mark_line(painter: &egui::Painter, pts: Vec<Pos2>, width: f32, selected: bool, alpha: u8) {
    if selected {
        painter.add(Shape::line(pts.clone(), Stroke::new(width + 2.0, MARK_HALO)));
        painter.add(Shape::line(pts, Stroke::new(width, MARK_CORE)));
    } else {
        painter.add(Shape::line(pts, Stroke::new(width, mark_ink(alpha))));
    }
}

/// How opaque the clip gain line and its breakpoints are on an unselected body.
pub(super) const GAIN_LINE_ALPHA: u8 = 170;

/// The lowest and highest pitch the lane shows for `notes`, worked out once per clip and frame: theirs
/// with a little room, or two octaves around middle C when there are none.
fn midi_pitch_span<'a>(notes: impl Iterator<Item = &'a soundcraft_midi::Note>) -> (i16, i16) {
    let (lo, hi) = notes.fold((127u8, 0u8), |(lo, hi), n| (lo.min(n.pitch), hi.max(n.pitch)));
    if lo > hi { (48, 72) } else { (i16::from(lo) - 2, i16::from(hi) + 2) }
}

/// Publish a settled clip under its lane's passive list without adding a pointer or focus target.
pub(super) fn describe_settled_clip(cl: &ClipLane<'_>, ui: &egui::Ui, list: egui::Id, list_name: Option<&str>, clip: &Clip) {
    let lane = cl.painter.clip_rect();
    let bounds = clip_rect(cl.s, cl.tl, cl.lane, clip).intersect(lane);
    if !ui.is_visible() || !bounds.is_positive() {
        return;
    }
    use crate::localization::text;
    use egui::accesskit::{Rect as AccessRect, Role};
    let kind = match &clip.content {
        ClipContent::Audio { .. } => text("Audio"),
        ClipContent::Midi { .. } => text("MIDI"),
        ClipContent::Video { .. } => text("Video"),
    };
    let access_bounds = |r: Rect| AccessRect::new(f64::from(r.min.x), f64::from(r.min.y), f64::from(r.max.x), f64::from(r.max.y));
    let ctx = ui.ctx();
    if !ctx.has_accesskit_node(list) {
        ctx.register_accesskit_parent(list, ui.unique_id());
        if ctx
            .accesskit_node_builder(list, |node| {
                node.set_role(Role::List);
                if let Some(name) = list_name.filter(|name| !name.trim().is_empty()) {
                    node.set_label(name);
                }
                node.set_bounds(access_bounds(lane));
            })
            .is_none()
        {
            return;
        }
    }
    let id = ui.scope_id().with(("timeline_clip", clip.id.0));
    ctx.register_accesskit_parent(id, list);
    let _ = ctx.accesskit_node_builder(id, |node| {
        let s = cl.s;
        let format = s.edit.main_counter;
        let start = s.format_position(clip.start, format);
        let length = soundcraft_time::format_length(clip.start, clip.length, format, s.sample_rate, &s.tempo, s.frame_rate);
        let name = if clip.name.trim().is_empty() { text("Clip") } else { &clip.name };
        node.set_role(Role::ListItem);
        node.set_label(format!("{name}, {kind}, {}: {start}, {}: {length}", text("Start"), text("Length")));
        let mut states =
            [clip.muted.then(|| text("Mute")), clip.edit_locked.then(|| text("Edit locked")), clip.time_locked.then(|| text("Time locked"))]
                .into_iter()
                .flatten();
        if let Some(state) = states.next() {
            let mut description = state.to_owned();
            for state in states {
                description.push_str(", ");
                description.push_str(state);
            }
            node.set_description(description);
        }
        node.set_read_only();
        node.set_selected(clip_selected(s, cl.track, clip));
        node.set_bounds(access_bounds(bounds));
    });
}

fn clip_selected(s: &Session, track: &Track, clip: &Clip) -> bool {
    s.edit.selected_clips.contains(&clip.id)
        || (s.edit.selected_tracks.contains(&track.id)
            && !s.edit.selection.is_empty()
            && s.edit.selection.start <= clip.start
            && s.edit.selection.end >= clip.end())
}

/// Colours and geometry shared by the body below the grid and the content above it.
pub(super) struct ClipDrawing<'a> {
    geom: ClipGeom<'a>,
    border: Stroke,
    part: Option<(f32, f32)>,
    covered_style: Option<(Color32, Stroke)>,
    style: Option<WaveformStyle>,
}

pub(super) fn draw_clip_background<'a>(cl: &ClipLane<'a>, clip: &Clip, cut: ClipCut, dim: bool) -> ClipDrawing<'a> {
    let ClipLane { app, painter, s, track, tl, lane, backdrop, .. } = *cl;
    let r = clip_rect(s, tl, lane, clip);
    let (x0, x1) = (r.min.x, r.max.x);
    let range = super::tracks::shown_selection(app, s, track);
    let selected = s.edit.selected_clips.contains(&clip.id) || range.is_some_and(|sel| sel.start <= clip.start && sel.end >= clip.end());
    let greyed = clip.muted || dim;
    let color = clip.color.unwrap_or(track.color);
    let options = &app.ui.waveform_appearance;
    let audio = !track.is_folder() && matches!(clip.content, ClipContent::Audio { .. });
    let appearance = options.appearance().filter(|_| audio);
    let paint_appearance = options.appearance().filter(|_| !dim && !track.is_folder() && !matches!(clip.content, ClipContent::Video { .. }));
    let adjustments = &app.ui.theme_adjustments;
    let light_inversion = paint_appearance.is_some() && adjustments.light_clip_inversion && crate::theme::is_light();
    let wave_tint = f32::from(adjustments.waveform_tint.min(100)) / 100.0;
    let base_colors = |selected: bool| {
        let (mut body, _, mut wave) = if light_inversion {
            // In Light, the selected style takes the dark body and light waveform of an ordinary Dark clip.
            crate::theme::clip_colors_in_mode(color, false, !selected)
        } else {
            clip_colors(color, selected)
        };
        if greyed {
            if light_inversion {
                let soften = |ink: Color32| ink.lerp_to_gamma(Color32::from_gray((ink.intensity() * 255.0).round() as u8), 0.65);
                body = soften(body);
                wave = soften(wave);
            } else {
                body = body.gamma_multiply(0.45);
                wave = Color32::from_gray(70);
            }
        }
        // See-through, a selected body is lifted against the lane under it, so its waveform
        // still reads on what shows.
        let body = match s.edit.flag("view.clip.transparency") {
            true if selected && !greyed && !light_inversion => selected_body_over(color, backdrop, CLIP_TRANSPARENCY),
            true => body.gamma_multiply(CLIP_TRANSPARENCY),
            false => body,
        };
        (body, wave)
    };
    let paint = |selected: bool| {
        let (mut body, mut wave) = base_colors(selected);
        let outline = Stroke::new(1.0, CLIP_OUTLINE);
        if let Some(values) = paint_appearance {
            let colors = values.clip(selected);
            body = colors.body(body);
            let strength = adjustments.selection_strength.min(100);
            if selected && strength < 100 {
                let (normal_body, _) = base_colors(false);
                let mix = f32::from(strength) / 100.0;
                body = values.clip(false).body(normal_body).lerp_to_gamma(body, mix);
            }
            let selection_polarity = selected && (!clip.muted || strength < 100 || wave_tint > 0.0);
            let fixed_polarity = light_inversion || selection_polarity || (!clip.muted && colors.minimum_contrast());
            let light_ink = if light_inversion { selected } else { !selected && !crate::theme::is_light() };
            wave = if light_inversion || clip.muted { colors.preset_wave(wave) } else { colors.raw_wave(wave, color) };
            if wave_tint > 0.0 {
                let mix = if clip.muted { wave_tint * 0.35 } else { wave_tint };
                wave = wave.lerp_to_gamma(crate::theme::rgb(color), mix);
            }
            if fixed_polarity {
                (body, wave) = crate::waveform_appearance::clip_with_wave_polarity(body, wave, backdrop, light_ink);
            }
            (body, wave, if !greyed && appearance.is_some() { colors.border() } else { outline })
        } else {
            (body, wave, outline)
        }
    };
    // The body is the whole clip: the name is a small pill drawn over it (see `draw_clip_pills`).
    let body_r = r;
    let vis = body_r.intersect(lane);
    // The waveform and fade curve share the same temporary envelope every frame.
    let (fade_in, fade_out) = clip_preview_fades(clip, app.gesture.as_ref().filter(|_| !dim));
    let prev = crossfade_partner(cl.clips, clip);
    let pitches = midi_pitch_span(match &clip.content {
        ClipContent::Midi { sequence } => sequence.notes.iter(),
        _ => [].iter(),
    });
    let (body, wave, border) = paint(selected);
    let mut g =
        ClipGeom { r, body_r, vis, x0, x1, body, wave, selected, dim, fade_in, fade_out, prev, cut, pitches, covered: None, covered_body: body };
    // A clip the selection covers only in part is drawn in up to three side-by-side parts, the
    // covered one in the selected colours, so every point of it is painted once: it looks the
    // same as a clip the selection covers whole, transparency included.
    let show_selection = !greyed || (clip.muted && paint_appearance.is_some() && (light_inversion || adjustments.selection_strength < 100));
    let part = range.filter(|sel| !selected && show_selection && sel.overlaps(&clip.range())).map(|sel| {
        // Both neighbours clip at the same physical pixel, so they meet with no seam or overlap.
        let ppp = painter.ctx().pixels_per_point();
        let snap = |x: f32| (x * ppp).round() / ppp;
        (snap(x_of(s, tl, sel.start).max(x0)), snap(x_of(s, tl, sel.end).min(x1)))
    });
    let part = part.filter(|(a, b)| b > a);
    let covered_style = part.map(|_| {
        let (body, wave, border) = paint(true);
        g.covered_body = body;
        (wave, border)
    });
    g.covered = match part {
        Some(span) => Some(span),
        _ if selected && show_selection => Some((x0, x1)),
        _ => None,
    };
    let style = audio.then(|| options.render_style()).flatten();
    let drawing = ClipDrawing { geom: g, border, part, covered_style, style };
    drawing.for_parts(painter, |painter, g, _| {
        painter.rect_filled(g.r, g.cut.corners(), g.body);
    });
    drawing
}

impl ClipDrawing<'_> {
    fn for_parts(&self, painter: &egui::Painter, mut draw: impl FnMut(&egui::Painter, &ClipGeom<'_>, Stroke)) {
        let g = self.geom;
        let (Some((a, b)), Some((wave, border))) = (self.part, self.covered_style) else {
            draw(painter, &g, self.border);
            return;
        };
        for (from, to, covered) in [(g.x0, a, false), (a, b, true), (b, g.x1, false)] {
            if to <= from {
                continue;
            }
            let seg = Rect::from_x_y_ranges(from..=to, g.r.y_range());
            let p = painter.with_clip_rect(painter.clip_rect().intersect(seg));
            let g = ClipGeom { vis: g.vis.intersect(p.clip_rect()), selected: covered, ..g };
            if covered {
                draw(&p, &ClipGeom { body: g.covered_body, wave, ..g }, border);
            } else {
                draw(&p, &g, self.border);
            }
        }
    }

    pub(super) fn span(&self) -> (f32, f32) {
        (self.geom.x0, self.geom.x1)
    }

    pub(super) fn draw_content_below<'a>(&self, cl: &ClipLane<'_>, clip: &Clip, later: impl Iterator<Item = &'a Self>)
    where
        Self: 'a,
    {
        let (left, right) = self.span();
        let mut covering = later
            .filter_map(|other| {
                let (a, b) = other.span();
                let g = &other.geom;
                (b > left && a < right && g.body.a() == 255 && g.covered_body.a() == 255).then_some((a, b))
            })
            .peekable();
        if covering.peek().is_none() {
            self.draw_content(cl, clip);
            return;
        }
        for (a, b) in super::tracks::spans_beside((left, right), covering) {
            let visible = cl.painter.clip_rect();
            let painter = cl.painter.with_clip_rect(visible.intersect(Rect::from_x_y_ranges(a..=b, visible.y_range())));
            if painter.clip_rect().is_positive() {
                self.draw_content(&ClipLane { painter: &painter, ..*cl }, clip);
            }
        }
    }

    pub(super) fn draw_content(&self, cl: &ClipLane<'_>, clip: &Clip) {
        self.for_parts(cl.painter, |painter, g, _| {
            draw_clip_content(&ClipLane { painter, ..*cl }, clip, g, self.style);
        });
        let g = &self.geom;
        draw_crossfade_tail(cl, g, self.style);
        // The lane draws its grid after the bodies. Keep the outline above it and below editing overlays.
        self.for_parts(cl.painter, |painter, g, border| draw_clip_outline(painter, g.r, g.cut, border));
        draw_gain_line(cl, clip, g);
        draw_fades(cl, clip, g);
        draw_clip_overlays(cl, clip, g);
    }
}

/// How opaque a clip body is with Clip Transparency on.
pub(super) const CLIP_TRANSPARENCY: f32 = 0.55;

/// At a shared cut the following clip draws the seam as its left edge.
fn draw_clip_outline(painter: &egui::Painter, r: Rect, cut: ClipCut, outline: Stroke) {
    if outline.is_empty() {
        return;
    }
    let corners = cut.corners();
    if cut.right {
        // Extend the right stroke past the scissor so its antialiasing stays outside the clip too.
        let past = r.with_max_x(r.max.x + outline.width + 1.0);
        painter.with_clip_rect(painter.clip_rect().intersect(r)).rect_stroke(past, corners, outline, StrokeKind::Inside);
    } else {
        painter.rect_stroke(r, corners, outline, StrokeKind::Inside);
    }
}

/// The clip body: waveform, MIDI notes or the offline notice.
fn draw_clip_content(cl: &ClipLane<'_>, clip: &Clip, g: &ClipGeom<'_>, style: Option<WaveformStyle>) {
    let ClipLane { app, painter, s, track, tl, .. } = *cl;
    let ClipGeom { body_r, vis, body, wave, fade_in, fade_out, selected, .. } = *g;
    let vis = vis.intersect(painter.clip_rect());
    match &clip.content {
        _ if track.view == "blocks" => {}
        ClipContent::Audio { source, .. } => {
            if let Some(audio) = s.pool.get(*source) {
                if vis.width() > 0.0 && vis.height() > 2.0 {
                    // Drawn with the fades being dragged, so the waveform follows them before release.
                    let preview;
                    let shown = if (fade_in, fade_out) == (clip.fade_in, clip.fade_out) {
                        clip
                    } else {
                        preview = Clip { fade_in, fade_out, ..clip.clone() };
                        &preview
                    };
                    waveform::draw_with_paint(
                        waveform::Canvas { painter: &painter.with_clip_rect(vis), s, tl },
                        shown,
                        audio,
                        track.channels(),
                        body_r,
                        WavePaint { color: wave, style },
                    );
                    let n = track.channels().min(crate::waveform::lanes(audio)).max(1);
                    for k in 1..n {
                        let y = body_r.min.y + body_r.height() / n as f32 * k as f32;
                        painter.line_segment([pos2(vis.min.x, y), pos2(vis.max.x, y)], Stroke::new(1.0, body.gamma_multiply(0.7)));
                    }
                }
            } else {
                missing_pill(
                    &painter.with_clip_rect(painter.clip_rect().intersect(body_r)),
                    body_r,
                    crate::localization::text("media offline").to_owned(),
                );
            }
        }
        ClipContent::Video { .. } => {} // thumbnails: video_track::draw_lane
        ClipContent::Midi { sequence } => {
            let canvas = crate::waveform::Canvas { painter: &painter.with_clip_rect(vis), s, tl };
            let customized_body = app.ui.waveform_appearance.appearance().map(|_| body);
            draw_midi_notes(canvas, body_r, clip.range(), &[&sequence.notes], g.pitches, wave, (selected, customized_body));
        }
    }
}

/// The notes in `notes` (in any order), placed from `span.start` and cut off at its end, across
/// `body_r` from the lowest of `pitches` to the highest. Only those in the painter's clip rectangle
/// (one part of a partly selected clip) are converted and drawn.
fn draw_midi_notes(
    canvas: crate::waveform::Canvas<'_>,
    body_r: Rect,
    span: Range,
    notes: &[&[soundcraft_midi::Note]],
    (lo, hi): (i16, i16),
    wave: Color32,
    (selected, customized_body): (bool, Option<Color32>),
) {
    let crate::waveform::Canvas { painter: p, s, tl } = canvas;
    let vis = p.clip_rect();
    let base_range = f32::from((hi - lo).max(1));
    let mid = f32::from(lo) + base_range * 0.5;
    let zoom = soundcraft_engine::midi_zoom(&s.edit);
    let eff_range = (base_range / zoom).max(1.0);
    let eff_lo = mid - eff_range * 0.5;
    let max_nh = (6.0 * zoom).clamp(6.0, 12.0);
    let nh = ((body_r.height() - 6.0) / eff_range).clamp(1.5, max_nh);
    let base = s.tempo.samples_to_ticks(span.start, s.sample_rate);
    // A note is drawn at least 2 points wide, so one ending up to 2 points before `vis` may still reach
    // into it. A note's ends round to the nearest sample, so the window reaches one sample further each
    // way, then the drawn x decides.
    let ticks_at = |x: f32, pad: Samples| s.tempo.samples_to_ticks((sample_at(s, tl, x) + pad).max(0), s.sample_rate) - base;
    let shown = ticks_at(vis.min.x - 2.0, -1)..=ticks_at(vis.max.x, 1);
    for n in notes.iter().flat_map(|n| n.iter()) {
        if n.start > *shown.end() || n.start + n.length < *shown.start() {
            continue;
        }
        let a = s.tempo.tick_to_samples(base + n.start, s.sample_rate);
        let b = s.tempo.tick_to_samples(base + n.start + n.length, s.sample_rate).min(span.end);
        let nx0 = x_of(s, tl, a);
        let nx1 = x_of(s, tl, b).max(nx0 + 2.0);
        if nx1 < vis.min.x || nx0 > vis.max.x {
            continue;
        }
        let y = body_r.max.y - 3.0 - ((f32::from(n.pitch) - eff_lo) / eff_range) * (body_r.height() - 6.0);
        if y + nh * 0.5 < vis.min.y || y - nh * 0.5 > vis.max.y {
            continue;
        }
        let strength = f32::from(n.velocity) / 127.0;
        let vcol = if let Some(body) = customized_body {
            let opacity = if selected { 0.9 + 0.1 * strength } else { 0.7 + 0.3 * strength };
            crate::waveform_appearance::ensure_contrast(wave, body).gamma_multiply(opacity)
        } else if selected {
            Color32::from_rgb(16, 16, 16)
        } else if crate::theme::is_light() {
            Color32::from_rgb(20, 20 + n.velocity, 40)
        } else {
            wave.gamma_multiply(0.5 + f32::from(n.velocity) / 254.0)
        };
        p.rect_filled(Rect::from_min_max(pos2(nx0, y - nh * 0.5), pos2(nx1, y + nh * 0.5)), 1.0, vcol);
    }
}

/// The waveform of the clip this one crossfades with, drawn over the overlap.
fn draw_crossfade_tail(cl: &ClipLane<'_>, g: &ClipGeom<'_>, style: Option<WaveformStyle>) {
    let ClipLane { app, painter, s, track, tl, backdrop, .. } = *cl;
    let ClipGeom { body_r, vis, x0, x1, dim, prev, .. } = *g;
    if s.edit.flag("waveform.overlapped_crossfades")
        && track.view != "blocks"
        && let Some(prev) = prev
        && let ClipContent::Audio { source, .. } = &prev.content
        && let Some(audio) = s.pool.get(*source)
    {
        let xf = Rect::from_min_max(pos2(x0, body_r.min.y), pos2(x_of(s, tl, prev.end()).min(x1), body_r.max.y)).intersect(vis);
        let light_inversion =
            app.ui.waveform_appearance.appearance().is_some() && app.ui.theme_adjustments.light_clip_inversion && crate::theme::is_light() && !dim;
        let clip_color = prev.color.unwrap_or(track.color);
        let tail = |selected: bool| {
            if light_inversion {
                let (_, _, tint) = crate::theme::clip_colors_in_mode(clip_color, false, !selected);
                let ink = if prev.muted { tint.lerp_to_gamma(Color32::from_gray(70), 0.35) } else { tint };
                let body = if selected { g.covered_body } else { g.body };
                crate::waveform_appearance::wave_with_polarity(ink, crate::theme::composite(body, backdrop), selected)
            } else if prev.muted || dim {
                Color32::from_gray(70)
            } else {
                crate::theme::crossfade_tail(clip_color, selected)
            }
        };
        // The tail takes the colours of the part of this clip it lies over.
        for (from, to, selected) in g.spans() {
            let part = Rect::from_x_y_ranges(from.max(xf.min.x)..=to.min(xf.max.x), xf.y_range());
            if part.width() > 0.0 {
                let canvas = crate::waveform::Canvas { painter: &painter.with_clip_rect(painter.clip_rect().intersect(part)), s, tl };
                let color = tail(selected);
                waveform::draw_with_paint(canvas, prev, audio, track.channels(), body_r, WavePaint { color, style });
            }
        }
    }
}

/// A bypassed clip gain line: dashed, its breakpoints hollow.
fn draw_bypassed_gain_line(painter: &egui::Painter, pts: &[Pos2], g: &ClipGeom<'_>) {
    for (from, to, selected) in g.spans().into_iter().filter(|(from, to, _)| to > from) {
        let p = painter.with_clip_rect(painter.clip_rect().intersect(Rect::from_x_y_ranges(from..=to, g.r.y_range())));
        let mut strokes = vec![Stroke::new(1.0, if selected { MARK_CORE } else { mark_ink(GAIN_LINE_ALPHA) })];
        if selected {
            strokes.insert(0, Stroke::new(3.0, MARK_HALO));
        }
        for stroke in strokes {
            p.extend(dashes(pts, p.clip_rect().x_range(), stroke));
            for at in pts.iter().skip(1).take(pts.len().saturating_sub(2)) {
                p.circle_stroke(*at, 2.5, stroke);
            }
        }
    }
}

/// The dashes of the line through `pts` that show within `shown`. A long clip zoomed in is millions of points wide, so
/// those off screen are never made, and an empty or inverted `shown` makes none. Each segment's dashes count from its own
/// start, so they stay put on the clip while the view scrolls.
fn dashes(pts: &[Pos2], shown: egui::Rangef, stroke: Stroke) -> Vec<Shape> {
    const DASH: f32 = 5.0;
    const GAP: f32 = 4.0;
    let mut shapes = Vec::new();
    // A span entirely off screen clips to an inverted range, which would pass for the whole stretch up to it.
    if shown.min > shown.max {
        return shapes;
    }
    for w in pts.windows(2) {
        let [a, b] = *w else { continue };
        if a.x.max(b.x) < shown.min || a.x.min(b.x) > shown.max {
            continue;
        }
        // In f64: an f32 is off by several points at the far end of a long clip.
        let (ax, ay) = (f64::from(a.x), f64::from(a.y));
        let (dx, dy) = (f64::from(b.x) - ax, f64::from(b.y) - ay);
        let length = dx.hypot(dy);
        let along = |x: f32| if dx == 0.0 { None } else { Some(((f64::from(x) - ax) / dx * length).clamp(0.0, length)) };
        let (from, to) = match (along(shown.min), along(shown.max)) {
            (Some(p), Some(q)) => (p.min(q), p.max(q)),
            _ => (0.0, length),
        };
        let period = f64::from(DASH + GAP);
        let from = (from / period).floor() * period;
        if length > 0.0 {
            let at = |d: f64| pos2((ax + dx * (d / length)) as f32, (ay + dy * (d / length)) as f32);
            shapes.extend(Shape::dashed_line(&[at(from), at(to)], stroke, DASH, GAP));
        }
    }
    shapes
}

/// The clip gain line and its icon.
fn draw_gain_line(cl: &ClipLane<'_>, clip: &Clip, g: &ClipGeom<'_>) {
    let ClipLane { painter, s, track, tl, lane, .. } = *cl;
    let ClipGeom { body_r, dim, .. } = *g;
    // Clip gain line, drawn from the same points its hit-test uses.
    let show_gain = s.edit.flag("view.clip.gain_line") && (!clip.gain_env.is_empty() || clip.gain_db.abs() > 0.01 || track.view == "clip_gain");
    if show_gain && body_r.height() > 12.0 {
        let pts = super::gain_line::line_points(s, tl, clip, body_r);
        // A breakpoint near an edge draws no dot past it.
        let painter = painter.with_clip_rect(body_r.intersect(painter.clip_rect()));
        if soundcraft_mix::clip_gain_bypassed(s, clip.id) {
            draw_bypassed_gain_line(&painter, &pts, g);
        } else {
            // Each part of the clip takes the ink that reads on its body.
            for p in pts.iter().skip(1).take(pts.len().saturating_sub(2)) {
                if g.covered.is_some_and(|(a, b)| (a..=b).contains(&p.x)) {
                    painter.circle_filled(*p, 3.5, MARK_HALO);
                    painter.circle_filled(*p, 2.5, MARK_CORE);
                } else {
                    painter.circle_filled(*p, 2.5, mark_ink(GAIN_LINE_ALPHA));
                }
            }
            g.mark_line(&painter, pts, 1.0, GAIN_LINE_ALPHA);
        }
    }
    if !dim && let Some((icon, galley, pill)) = gain_pill(painter, s, tl, lane, clip) {
        // The icon and its value sit on a pill like the name's, so they read on any body.
        let col = Color32::from_rgba_unmultiplied(255, 255, 255, 200);
        let painter = painter.with_clip_rect(body_r.intersect(painter.clip_rect()));
        let text_x = icon.max.x + 3.0;
        painter.rect_filled(pill, CornerRadius::same(3), PILL_BG);
        painter.line_segment([pos2(icon.center().x, icon.min.y), pos2(icon.center().x, icon.max.y)], Stroke::new(1.0, col));
        painter.rect_filled(Rect::from_center_size(pos2(icon.center().x, icon.center().y + 2.0), vec2(icon.width(), 3.0)), 1.0, col);
        painter.galley(pos2(text_x, icon.center().y - galley.size().y * 0.5), galley, Color32::WHITE);
    }
}

/// The clip gain icon's rect, its value's text and the pill they sit on, when the icon shows.
fn gain_pill(painter: &egui::Painter, s: &Session, tl: Rect, lane: Rect, clip: &Clip) -> Option<(Rect, Arc<egui::Galley>, Rect)> {
    let icon = clip_gain_icon(s, tl, lane, clip)?;
    let off = if soundcraft_mix::clip_gain_bypassed(s, clip.id) { format!(", {}", crate::localization::text("off")) } else { String::new() };
    let galley = painter.layout_no_wrap(format!("{:+.1} dB{off}", clip.gain_db), regular(9.5), Color32::WHITE);
    let pill = Rect::from_min_max(pos2(icon.min.x - 2.0, icon.min.y - 1.0), pos2(icon.max.x + 3.0 + galley.size().x + PILL_PAD, icon.max.y + 1.0));
    Some((icon, galley, pill))
}

/// The fade curves, their midpoint handles and the crossfade partner's fade-out.
fn draw_fades(cl: &ClipLane<'_>, clip: &Clip, g: &ClipGeom<'_>) {
    let ClipLane { app, painter, s, track, tl, .. } = *cl;
    let ClipGeom { body_r, vis, x0, x1, body, covered_body, dim, fade_in, fade_out, prev, .. } = *g;
    let in_covered = |x: f32| g.covered.is_some_and(|(a, b)| (a..=b).contains(&x));
    let vis_painter = painter.with_clip_rect(vis);
    // Each part of the clip takes the ink that reads on its body.
    let curve = |pts: Vec<Pos2>| g.mark_line(&vis_painter, pts, 1.2, 90);
    for (side, fade) in [(true, fade_in), (false, fade_out)] {
        if fade.len <= 0 {
            continue;
        }
        let (a, b) =
            if side { (x0, x_of(s, tl, clip.start.saturating_add(fade.len))) } else { (x_of(s, tl, clip.end().saturating_sub(fade.len)), x1) };
        let pixels_per_point = painter.pixels_per_point();
        let dragging = matches!(app.gesture, Some(Gesture::Fade { clip: id, fade_in, .. }) if id == clip.id && fade_in == side);
        // An edge drag commits at least one sample. A settled minimum fade with no raster width would paint a vertical line over the outline.
        if fade.len == 1 && !dragging {
            // The drawn body has a minimum width. Measure the fade against the actual clip edge.
            let end = if side { b } else { x_of(s, tl, clip.end()) };
            if ((end - a) * pixels_per_point).round() == 0.0 {
                continue;
            }
        }
        curve(fade_curve_points(fade, side, a, b, body_r, pixels_per_point));
        let midpoint = fade_control_position(fade, a, b, body_r);
        let active = matches!(app.gesture, Some(Gesture::FadeCurve { clip: id, fade_in, .. }) if id == clip.id && fade_in == side);
        let hovered = painter.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|p| near_fade_midpoint(p, midpoint));
        if !dim && s.edit.tool == Tool::Smart && super::automation::lane_automation(track).is_none() && b - a >= 32.0 && vis.contains(midpoint) {
            // Filled and ringed like the part of the clip it sits in. Hovered or dragged, a white
            // ring brightens; the dark ring on a selected body grows and thickens instead.
            let covered = in_covered(midpoint.x);
            let lit = active || hovered;
            let (radius, ring) = match (covered, lit) {
                (true, true) => (4.5, Stroke::new(2.0, MARK_CORE)),
                (true, false) => (3.5, Stroke::new(1.0, MARK_CORE)),
                (false, _) => (3.5, Stroke::new(1.0, mark_ink(if lit { 230 } else { 200 }))),
            };
            vis_painter.circle(midpoint, radius, if covered { covered_body } else { body }, ring);
        }
    }
    // The fade-out of the clip this one crossfades with, drawn over the overlap.
    if let Some(c) = prev.filter(|c| c.fade_out.len > 0) {
        let (a, b) = (x_of(s, tl, c.end().saturating_sub(c.fade_out.len)), x_of(s, tl, c.end()));
        curve(fade_curve_points(c.fade_out, false, a, b, body_r, painter.ctx().pixels_per_point()));
    }
}

/// Optional clip overlays (View › Clip).
fn draw_clip_overlays(cl: &ClipLane<'_>, clip: &Clip, g: &ClipGeom<'_>) {
    let ClipLane { painter, s, clips, sorted, tl, lane, on_top, .. } = *cl;
    let ClipGeom { r, dim, .. } = *g;
    // Optional clip overlays (View › Clip).
    let ov = Color32::from_rgb(16, 16, 16);
    if s.edit.flag("view.clip.sync_point") && clip.sync_point > 0 && clip.sync_point <= clip.length {
        let x = x_of(s, tl, clip.start + clip.sync_point);
        painter.add(Shape::convex_polygon(
            vec![pos2(x - 4.0, r.max.y - 1.0), pos2(x + 4.0, r.max.y - 1.0), pos2(x, r.max.y - 7.0)],
            Color32::WHITE,
            Stroke::NONE,
        ));
        painter.line_segment([pos2(x, r.min.y), pos2(x, r.max.y)], Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 90)));
    }
    // The gain pill drawn at the clip's bottom-left (see `draw_gain_line`), which the other marks
    // there keep clear of.
    let gain = if dim { None } else { gain_pill(painter, s, tl, lane, clip).map(|(_, _, pill)| pill) };
    // The time label and the FX pill share the bottom row with the gain pill, laid out together.
    let fx = (s.edit.flag("view.clip.effects_status") && s.edit.values.keys().any(|k| k.starts_with(&format!("clip_fx.{}.", clip.id.0))))
        .then(|| painter.layout_no_wrap("FX".to_owned(), bold(9.0), FX_MARK).size() + vec2(2.0 * PILL_PAD, 2.0));
    let row = bottom_row(r, lane, gain, fx);
    if let Some(tt) = clip_time_text(s, clip)
        && r.height() > 30.0
        && let Some((x, right)) = row.time
    {
        let mut clip_r = r.intersect(lane);
        clip_r.max.x = clip_r.max.x.min(right);
        painter.with_clip_rect(clip_r).text(pos2(x, r.max.y - 7.0), Align2::LEFT_CENTER, tt, regular(9.0), ov);
    }
    if let Some(fx) = row.fx {
        let p = painter.with_clip_rect(painter.clip_rect().intersect(r));
        text_pill(&p, fx.right_center(), Align2::RIGHT_CENTER, "FX".to_owned(), bold(9.0), FX_MARK);
    }
    if s.edit.flag("view.clip.overlap_shadows") && on_top != Some(clip.id) {
        // Shade where a later clip covers this one (crossfades and layered edits). Only clips that
        // start inside this one can: on a sorted track, find them instead of checking every clip.
        let later = if sorted {
            let from = clips.partition_point(|o| o.start <= clip.start);
            clips.get(from..clips.partition_point(|o| o.start < clip.end()).max(from)).unwrap_or_default()
        } else {
            clips
        };
        for o in later {
            if o.id != clip.id && o.start > clip.start && o.start < clip.end() {
                let x0 = x_of(s, tl, o.start);
                let x1 = x_of(s, tl, clip.end().min(o.end()));
                painter.rect_filled(Rect::from_min_max(pos2(x0, r.min.y), pos2(x1, r.max.y)), 0.0, Color32::from_black_alpha(70));
            }
        }
    }
    // Video clips get their pills from `video_track::draw_lane`, after their thumbnails.
    if !clip.is_video() {
        draw_clip_labels(painter, s, tl, lane, clip);
    }
}

/// The overlays along a clip's bottom, which share one row with the gain pill at its left.
#[derive(Debug, PartialEq)]
pub(super) struct BottomRow {
    /// The time label's left edge and the right edge it is cut at; `None` with no room left for it.
    pub(super) time: Option<(f32, f32)>,
    /// The FX pill; `None` when it is not shown or would cover the gain pill on a narrow clip.
    pub(super) fx: Option<Rect>,
}

/// Lays out the bottom row of clip `r` in `lane`: the time label goes past the `gain` pill and
/// is cut short before an FX pill of size `fx` at the right, so no two overlap.
pub(super) fn bottom_row(r: Rect, lane: Rect, gain: Option<Rect>, fx: Option<egui::Vec2>) -> BottomRow {
    let fx = fx
        .map(|size| Align2::RIGHT_CENTER.anchor_size(pos2(r.max.x - 4.0, r.max.y - 7.0), size))
        .filter(|f| gain.is_none_or(|g| g.max.x + PILL_INSET <= f.min.x));
    let x = gain.map_or(r.min.x.max(lane.min.x) + 4.0, |p| p.max.x + 4.0);
    let right = fx.map_or(r.max.x.min(lane.max.x), |f| f.min.x - PILL_INSET);
    BottomRow { time: (right > x).then_some((x, right)), fx }
}

/// The clip's start (or original) time label for the overlays, when one is shown.
fn clip_time_text(s: &Session, clip: &Clip) -> Option<String> {
    if s.edit.flag("view.clip.time.current") {
        Some(s.format_position(clip.start, s.edit.main_counter))
    } else if s.edit.flag("view.clip.time.original") || s.edit.flag("view.clip.time.user") {
        let src = clip.source().and_then(|id| s.source(id))?;
        Some(s.format_position(recorded_at(s, src.time_reference).saturating_add(clip.source_offset()), TimeFormat::Timecode))
    } else {
        None
    }
}

/// Where a clip sits in its lane: one point in from the lane's top and bottom, at least one point wide.
pub(super) fn clip_rect(s: &Session, tl: Rect, lane: Rect, clip: &Clip) -> Rect {
    let x0 = x_of(s, tl, clip.start);
    let x1 = x_of(s, tl, clip.end()).max(x0 + 1.0);
    Rect::from_min_max(pos2(x0, lane.min.y + 1.0), pos2(x1, lane.max.y - 1.0))
}

/// The pills of `clip` (name, marks). Drawn right after the clip itself, so clips and overlays drawn later cover them.
pub(crate) fn draw_clip_labels(painter: &egui::Painter, s: &Session, tl: Rect, lane: Rect, clip: &Clip) {
    let r = clip_rect(s, tl, lane, clip);
    if r.max.x < lane.min.x || r.min.x > lane.max.x {
        return;
    }
    let show_name = clip_name_shown(s, lane);
    let marks = clip_marks(clip, s.edit.flag("view.clip.rating"));
    draw_clip_pills(painter, lane, r, show_name.then_some(clip.name.as_str()), &marks);
}

/// The marks a clip carries at its top-right: its star rating and a lock when edit- or time-locked.
pub(super) fn clip_marks(clip: &Clip, show_rating: bool) -> String {
    let mut marks = if show_rating && clip.rating > 0 { "★".repeat(usize::from(clip.rating.min(5))) } else { String::new() };
    if clip.edit_locked || clip.time_locked {
        if !marks.is_empty() {
            marks.push(' ');
        }
        marks.push('🔒');
    }
    marks
}

/// Gap between a pill and the clip outline's inner edge (so the pill sits 1 pt inside the outline).
pub(super) const PILL_INSET: f32 = 2.0;
pub(super) const PILL_HEIGHT: f32 = 14.0;
/// Horizontal padding between a pill's edge and its text.
pub(super) const PILL_PAD: f32 = 3.0;
/// The narrowest name pill worth drawing: its padding plus about one letter.
pub(super) const PILL_MIN_WIDTH: f32 = 12.0;
/// Black, a little over half opaque, behind white text: dark enough for 4.5:1 even over a white
/// selected body, so it reads on the light and the dark clip bodies alike.
pub(super) const PILL_BG: Color32 = Color32::from_black_alpha(150);
/// The FX mark's pale yellow, light enough for 4.5:1 on the pill.
pub(super) const FX_MARK: Color32 = Color32::from_rgb(255, 240, 150);

/// Says in the middle of `body` that a clip's file is missing, on the theme's red so it stands out from the clip.
pub(crate) fn missing_pill(painter: &egui::Painter, body: Rect, text: String) {
    let t = Tokens::current();
    pill(painter, body.center(), Align2::CENTER_CENTER, text, regular(10.0), t.missing_text, t.missing);
}

/// `text` in `ink` on a dark pill like the name's, placed by `align` at `at`, so it reads on any
/// clip body.
pub(crate) fn text_pill(painter: &egui::Painter, at: Pos2, align: Align2, text: String, font: egui::FontId, ink: Color32) {
    pill(painter, at, align, text, font, ink, PILL_BG);
}

fn pill(painter: &egui::Painter, at: Pos2, align: Align2, text: String, font: egui::FontId, ink: Color32, ground: Color32) {
    let galley = painter.layout_no_wrap(text, font, ink);
    let rect = align.anchor_size(at, galley.size() + vec2(2.0 * PILL_PAD, 2.0));
    painter.rect_filled(rect, CornerRadius::same(3), ground);
    painter.galley(rect.center() - galley.size() * 0.5, galley, ink);
}

/// Width of the name pill: the text plus its padding, capped to the `room` the clip leaves it (the text is then
/// cut cleanly at the pill's edge, with no ellipsis). `None` when there is no room for anything useful.
pub(super) fn name_pill_width(room: f32, text_w: f32) -> Option<f32> {
    if room.is_nan() || room < PILL_MIN_WIDTH {
        return None;
    }
    Some((text_w.max(0.0) + 2.0 * PILL_PAD).min(room))
}

/// Left edge of the marks pill, which sits at the clip's top-right: `None` when the clip is too narrow to hold it
/// (it would veil the clip), where `left` is the leftmost x a pill may use.
pub(super) fn marks_pill_left(left: f32, clip_right: f32, w: f32) -> Option<f32> {
    let x = clip_right - PILL_INSET - w;
    (x >= left).then_some(x)
}

/// The clip's name as a small rounded pill at its top-left, and its marks (rating, lock) as a matching pill at the
/// top-right. The name keeps clear of the marks and floats to the left edge of the lane when the clip starts
/// off-screen, so it stays readable while scrolling.
fn draw_clip_pills(painter: &egui::Painter, lane: Rect, r: Rect, name: Option<&str>, marks: &str) {
    let p = painter.with_clip_rect(painter.clip_rect().intersect(r));
    let pill = |rect: Rect, galley: Arc<egui::Galley>| {
        p.rect_filled(rect, CornerRadius::same(3), PILL_BG);
        let at = pos2(rect.min.x + PILL_PAD, rect.center().y - galley.size().y * 0.5);
        p.with_clip_rect(p.clip_rect().intersect(rect)).galley(at, galley, Color32::WHITE);
    };
    let top = r.min.y + PILL_INSET;
    let left = r.min.x.max(lane.min.x) + PILL_INSET;
    let mut right = r.max.x.min(lane.max.x) - PILL_INSET;
    if !marks.is_empty() {
        let galley = p.layout_no_wrap(marks.to_owned(), regular(9.0), Color32::WHITE);
        let w = galley.size().x + 2.0 * PILL_PAD;
        if let Some(x) = marks_pill_left(left, r.max.x, w) {
            right = right.min(x - PILL_INSET);
            pill(Rect::from_min_size(pos2(x, top), vec2(w, PILL_HEIGHT)), galley);
        }
    }
    // No layout where no pill fits: zoomed out on a large session, most clips are too narrow.
    if let Some(name) = name.filter(|n| !n.is_empty() && right - left >= PILL_MIN_WIDTH) {
        let galley = p.layout_no_wrap(name.to_owned(), bold(10.0), Color32::WHITE);
        if let Some(w) = name_pill_width(right - left, galley.size().x) {
            pill(Rect::from_min_size(pos2(left, top), vec2(w, PILL_HEIGHT)), galley);
        }
    }
}

/// The 1 pt outline around a clip.
pub(super) const CLIP_OUTLINE: Color32 = Color32::from_rgb(10, 10, 10);

/// How a clip meets its neighbours in the playlist. Two clips butted at a cut share ONE 1 pt line, as in
/// the incumbent: the later clip draws it (its left edge), the earlier one drops its right edge, and both
/// sides of the cut have square corners. A gap or an overlap leaves the clip drawn on its own.
/// Selection only recolours the body, so it never changes which edges are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ClipCut {
    /// Starts exactly where the clip before it ends.
    pub(super) left: bool,
    /// Ends exactly where the clip after it starts.
    pub(super) right: bool,
}

impl ClipCut {
    /// The body's corners: square on a side that meets another clip, rounded otherwise.
    pub(super) fn corners(self) -> CornerRadius {
        let (nw, ne) = (if self.left { 0 } else { 2 }, if self.right { 0 } else { 2 });
        CornerRadius { nw, ne, sw: nw, se: ne }
    }
}

/// The cut of the clip spanning `start..end`, given the `(start, end)` of every other clip of its playlist, in any
/// order (a playlist's order is its stacking order, not its time order). A side is butted when another clip ends
/// (or starts) exactly there and no third clip covers that point.
pub(super) fn clip_cut(start: Samples, end: Samples, others: impl IntoIterator<Item = (Samples, Samples)>) -> ClipCut {
    // An empty clip has no span to share a line with.
    if end <= start {
        return ClipCut::default();
    }
    let (mut left, mut right, mut left_covered, mut right_covered) = (false, false, false, false);
    for (s, e) in others.into_iter().filter(|(s, e)| e > s) {
        left |= e == start;
        right |= s == end;
        left_covered |= s < start && start < e;
        right_covered |= s < end && end < e;
    }
    ClipCut { left: left && !left_covered, right: right && !right_covered }
}

/// [`clip_cut`] for `clip` among its playlist's `clips`, scanning them all.
pub(super) fn clip_cut_in<C: Borrow<Clip>>(clips: &[C], clip: &Clip) -> ClipCut {
    clip_cut(clip.start, clip.end(), clips.iter().map(C::borrow).filter(|c| c.id != clip.id).map(|c| (c.start, c.end())))
}

/// [`clip_cut`] for each clip of a playlist. Sorted by start (the usual case), one pass over the playlist and two
/// binary searches per clip, so large sessions do no per-clip scan every frame; unsorted, a scan per clip.
pub(super) fn clip_cuts<C: Borrow<Clip>>(clips: &[C]) -> impl Fn(&Clip) -> ClipCut + '_ {
    // reach[k]: the furthest end of the first k clips (empty clips reach nothing).
    let reach: Option<Vec<Samples>> = clips.is_sorted_by_key(|c| c.borrow().start).then(|| {
        std::iter::once(Samples::MIN)
            .chain(clips.iter().map(C::borrow).scan(Samples::MIN, |far, c| {
                if c.end() > c.start {
                    *far = (*far).max(c.end());
                }
                Some(*far)
            }))
            .collect()
    });
    move |clip| {
        let Some(reach) = &reach else { return clip_cut_in(clips, clip) };
        let (start, end) = (clip.start, clip.end());
        if end <= start {
            return ClipCut::default();
        }
        let reached = |k: usize| reach.get(k).copied().unwrap_or(Samples::MIN);
        // Butted and uncovered on the left: the clips starting before it reach exactly its start. On the right: the
        // clips starting before its end (itself included) reach exactly its end, and a clip starts there.
        let before = clips.partition_point(|c| c.borrow().start < start);
        let upto = clips.partition_point(|c| c.borrow().start < end);
        let next = clips.get(upto..).unwrap_or_default().iter().map(C::borrow).take_while(|c| c.start == end).any(|c| c.end() > c.start);
        ClipCut { left: reached(before) == start, right: next && reached(upto) == end }
    }
}

/// The earlier clip of a crossfade pair: the one before `clip` in its playlist, overlapping its start.
fn crossfade_partner<'a>(clips: &[&'a Clip], clip: &Clip) -> Option<&'a Clip> {
    let i = clips.partition_point(|c| c.start < clip.start);
    clips.get(i).filter(|c| c.id == clip.id)?;
    clips.get(i.checked_sub(1)?).copied().filter(|c| c.end() > clip.start)
}
