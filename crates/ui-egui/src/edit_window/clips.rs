use super::drag::fade_drag_preview;
use super::input::{clip_gain_icon, near_fade_midpoint};
use super::layout::{sample_at, x_of};
use super::{
    Align2, AutoParam, Clip, ClipContent, Color32, CornerRadius, Gesture, GridValue, NoteValue, Pos2, Range, Rect, Samples, Session, Shape, SoundApp,
    Stroke, StrokeKind, TimeFormat, Tokens, Tool, Track, bold, clip_colors, format_position, pos2, regular, vec2,
};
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
}

impl GridLines {
    /// Collect and project visible lines before drawing any lanes in this frame.
    pub(super) fn new(s: &Session, tl: Rect) -> Self {
        let mut lines = Self::default();
        let view = Range::new(sample_at(s, tl, tl.min.x).max(0), sample_at(s, tl, tl.max.x));
        let sr = s.sample_rate;
        // Bar lines always; grid lines when enabled and dense enough.
        let bar = GridValue::Note { value: NoteValue::Bar, dotted: false, triplet: false };
        let bar_px = bar.step_samples(view.start, sr, &s.tempo, s.frame_rate) as f64 / s.edit.zoom.samples_per_px;
        if bar_px > 6.0 {
            lines.bars = bar.lines(view.start, view.end, sr, &s.tempo, s.frame_rate, 600).into_iter().map(|at| x_of(s, tl, at)).collect();
        }
        if s.edit.grid_lines {
            let visible_columns = tl.width().ceil().clamp(1.0, 16_384.0) as usize;
            lines.grid = visible_grid(s, view, visible_columns).into_iter().map(|at| x_of(s, tl, at)).collect();
        }
        lines
    }

    /// Draw the prepared lines on one lane, preserving bar and grid colors and stacking order.
    pub(super) fn draw(&self, painter: &egui::Painter, lane: Rect) {
        let t = Tokens::current();
        for (positions, color) in [(&self.bars, t.bar_line), (&self.grid, t.grid_line)] {
            let col = grid_veil(color, t.playlist_bg);
            for &x in positions {
                painter.line_segment([pos2(x, lane.min.y), pos2(x, lane.max.y)], Stroke::new(1.0, col));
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

/// The take `track` is recording, drawn in red as it grows, as in Pro Tools.
pub(super) fn draw_live_take(app: &SoundApp, painter: &egui::Painter, s: &Session, track: &Track, tl: Rect, lane: Rect) {
    let Some(rec) = &app.recorder else { return };
    let Some(take) = rec.live_take(track.id) else { return };
    let block_len = soundcraft_playback::record::LIVE_BLOCK as f64 * s.sample_rate.as_f64() / f64::from(rec.sample_rate.max(1));
    let len = soundcraft_time::to_samples(take.first().map_or(0, Vec::len) as f64 * block_len);
    let sel = s.edit.selection;
    let (start, pass) = if s.edit.loop_record && !sel.is_empty() { (sel.start, Some(sel.len())) } else { (app.record_start, None) };
    let Some((origin, span)) = soundcraft_engine::io::live_span(start, pass, app.punch, len) else { return };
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

/// The translucent white or black that turns `bg` into `line`, so grid lines also show over clips.
fn grid_veil(line: Color32, bg: Color32) -> Color32 {
    let level = |c: Color32| (f32::from(c.r()) + f32::from(c.g()) + f32::from(c.b())) / 3.0;
    let (l, b) = (level(line), level(bg));
    if l > b {
        Color32::from_white_alpha(((l - b) / (255.0 - b) * 255.0).round() as u8)
    } else {
        Color32::from_black_alpha(((b - l) / b.max(1.0) * 255.0).round() as u8)
    }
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
}

/// `cut`: how the clip meets its neighbours in its playlist (see [`clip_cuts`]).
pub(super) fn draw_clip(cl: &ClipLane<'_>, clip: &Clip, cut: ClipCut, dim: bool) {
    draw_clip_with_selection(cl, clip, cut, dim, false);
    finish_clip(cl, clip, cut, dim);
}

/// Paint disjoint portions of a clip so transparent fills are never
/// composited twice. Labels are painted once after the portions.
pub(super) fn draw_clip_selection(cl: &ClipLane<'_>, clip: &Clip, cut: ClipCut, dim: bool) {
    let s = cl.s;
    let sel = s.edit.selection;
    if !s.edit.selected_tracks.contains(&cl.track.id)
        || sel.is_empty()
        || s.edit.selected_clips.contains(&clip.id)
        || (sel.start <= clip.start && sel.end >= clip.end())
        || sel.end <= clip.start
        || sel.start >= clip.end()
    {
        draw_clip(cl, clip, cut, dim);
        return;
    }
    let r = clip_rect(s, cl.tl, cl.lane, clip);
    let bounds = cl.painter.clip_rect();
    let left = x_of(s, cl.tl, sel.start).clamp(r.min.x, r.max.x);
    let right = x_of(s, cl.tl, sel.end).clamp(r.min.x, r.max.x);
    for (from, to, selected) in [(bounds.min.x, left, false), (left, right, true), (right, bounds.max.x, false)] {
        let visible = Rect::from_min_max(pos2(from, bounds.min.y), pos2(to, bounds.max.y)).intersect(bounds);
        if visible.is_positive() {
            let painter = cl.painter.with_clip_rect(visible);
            draw_clip_with_selection(&ClipLane { painter: &painter, ..*cl }, clip, cut, dim, selected);
        }
    }
    finish_clip(cl, clip, cut, dim);
}

fn draw_clip_with_selection(cl: &ClipLane<'_>, clip: &Clip, cut: ClipCut, dim: bool, time_selected: bool) {
    let ClipLane { app, painter, s, track, tl, lane, .. } = *cl;
    let r = clip_rect(s, tl, lane, clip);
    let (x0, x1) = (r.min.x, r.max.x);
    let selected = time_selected
        || s.edit.selected_clips.contains(&clip.id)
        || (s.edit.selected_tracks.contains(&track.id)
            && !s.edit.selection.is_empty()
            && s.edit.selection.start <= clip.start
            && s.edit.selection.end >= clip.end());
    let color = clip.color.unwrap_or(track.color);
    let (mut body, _, mut wave) = clip_colors(color, selected);
    if clip.muted || dim {
        body = body.gamma_multiply(0.45);
        wave = Color32::from_rgb(70, 70, 70);
    }
    let body = if s.edit.flag("view.clip.transparency") { body.gamma_multiply(0.55) } else { body };
    let corners = cut.corners();
    let outline = Stroke::new(1.0, CLIP_OUTLINE);
    if cut.right {
        // The cut's single line is drawn by the next clip: stroke past our right edge and clip it away.
        painter.rect_filled(r, corners, body);
        let past = Rect::from_min_max(r.min, pos2(r.max.x + 2.0, r.max.y));
        painter.with_clip_rect(painter.clip_rect().intersect(r)).rect_stroke(past, corners, outline, StrokeKind::Inside);
    } else {
        painter.rect(r, corners, body, outline, StrokeKind::Inside);
    }
    // The body is the whole clip: the name is a small pill drawn over it (see `draw_clip_pills`).
    let body_r = r;
    let vis = body_r.intersect(lane);
    // The waveform and fade curve share the same temporary envelope every frame.
    let (fade_in, fade_out) = clip_preview_fades(clip, app.gesture.as_ref().filter(|_| !dim));
    let prev = crossfade_partner(cl.clips, clip);
    let g = ClipGeom { r, body_r, vis, x0, x1, body, wave, selected, dim, fade_in, fade_out, prev };
    draw_clip_content(cl, clip, &g);
    draw_crossfade_tail(cl, &g);
    draw_gain_line(cl, clip, &g);
    draw_fades(cl, clip, &g);
    draw_clip_overlays(cl, clip, &g);
}

/// The clip body: waveform, MIDI notes or the offline notice.
fn draw_clip_content(cl: &ClipLane<'_>, clip: &Clip, g: &ClipGeom<'_>) {
    let ClipLane { painter, s, track, tl, .. } = *cl;
    let ClipGeom { body_r, vis, body, wave, selected, fade_in, fade_out, .. } = *g;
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
                    crate::waveform::draw(
                        crate::waveform::Canvas { painter: &painter.with_clip_rect(vis), s, tl },
                        shown,
                        audio,
                        track.channels(),
                        body_r,
                        wave,
                    );
                    let n = track.channels().min(crate::waveform::lanes(audio)).max(1);
                    for k in 1..n {
                        let y = body_r.min.y + body_r.height() / n as f32 * k as f32;
                        painter.line_segment([pos2(vis.min.x, y), pos2(vis.max.x, y)], Stroke::new(1.0, body.gamma_multiply(0.7)));
                    }
                }
            } else {
                painter.text(
                    body_r.center(),
                    Align2::CENTER_CENTER,
                    crate::localization::text("media offline"),
                    regular(10.0),
                    Color32::from_rgb(220, 120, 120),
                );
            }
        }
        ClipContent::Video { .. } => {} // thumbnails: video_track::draw_lane
        ClipContent::Midi { sequence } => {
            let (lo, hi) = sequence.notes.iter().fold((127u8, 0u8), |(lo, hi), n| (lo.min(n.pitch), hi.max(n.pitch)));
            let (lo, hi) = if lo > hi { (48, 72) } else { (lo.saturating_sub(2), hi.saturating_add(2)) };
            let span = f32::from(hi.saturating_sub(lo).max(1));
            let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
            let p = painter.with_clip_rect(vis);
            for n in &sequence.notes {
                let a = s.tempo.tick_to_samples(base + n.start, s.sample_rate);
                let b = s.tempo.tick_to_samples(base + n.start + n.length, s.sample_rate).min(clip.end());
                let nx0 = x_of(s, tl, a);
                let nx1 = x_of(s, tl, b).max(nx0 + 2.0);
                if nx1 < vis.min.x || nx0 > vis.max.x {
                    continue;
                }
                let y = body_r.max.y - 3.0 - (f32::from(n.pitch.saturating_sub(lo)) / span) * (body_r.height() - 6.0);
                let nh = ((body_r.height() - 6.0) / span).clamp(1.5, 6.0);
                let vcol = if crate::theme::is_light() {
                    Color32::from_rgb(20, 20 + n.velocity, 40)
                } else {
                    wave.gamma_multiply(0.5 + f32::from(n.velocity) / 254.0)
                };
                p.rect_filled(
                    Rect::from_min_max(pos2(nx0, y - nh * 0.5), pos2(nx1, y + nh * 0.5)),
                    1.0,
                    if selected { Color32::from_rgb(16, 16, 16) } else { vcol },
                );
            }
        }
    }
}

/// The waveform of the clip this one crossfades with, drawn over the overlap.
fn draw_crossfade_tail(cl: &ClipLane<'_>, g: &ClipGeom<'_>) {
    let ClipLane { painter, s, track, tl, .. } = *cl;
    let ClipGeom { body_r, vis, x0, x1, dim, prev, .. } = *g;
    if s.edit.flag("waveform.overlapped_crossfades")
        && track.view != "blocks"
        && let Some(prev) = prev
        && let ClipContent::Audio { source, .. } = &prev.content
        && let Some(audio) = s.pool.get(*source)
    {
        let xf = Rect::from_min_max(pos2(x0, body_r.min.y), pos2(x_of(s, tl, prev.end()).min(x1), body_r.max.y)).intersect(vis);
        let tail = if prev.muted || dim {
            Color32::from_rgb(70, 70, 70)
        } else {
            clip_colors(prev.color.unwrap_or(track.color), false).2.gamma_multiply(0.6)
        };
        crate::waveform::draw(crate::waveform::Canvas { painter: &painter.with_clip_rect(xf), s, tl }, prev, audio, track.channels(), body_r, tail);
    }
}

/// The clip gain line and its icon.
fn draw_gain_line(cl: &ClipLane<'_>, clip: &Clip, g: &ClipGeom<'_>) {
    let ClipLane { painter, s, track, tl, .. } = *cl;
    let ClipGeom { body_r, .. } = *g;
    // Clip gain line, drawn from the same points its hit-test uses.
    let show_gain = s.edit.flag("view.clip.gain_line") && (!clip.gain_env.is_empty() || clip.gain_db.abs() > 0.01 || track.view == "clip_gain");
    if show_gain && body_r.height() > 12.0 {
        let col = Color32::from_rgba_unmultiplied(255, 255, 255, 170);
        let pts = super::gain_line::line_points(s, tl, clip, body_r);
        // Breakpoints a trim has left past the clip's edges stay in the envelope but draw nothing.
        let painter = painter.with_clip_rect(body_r.intersect(painter.clip_rect()));
        for p in pts.iter().skip(1).take(clip.gain_env.len()) {
            painter.circle_filled(*p, 2.5, col);
        }
        painter.add(Shape::line(pts, Stroke::new(1.0, col)));
    }
}

/// Paint labels once, after the clip's selected and unselected portions.
fn finish_clip(cl: &ClipLane<'_>, clip: &Clip, cut: ClipCut, dim: bool) {
    let ClipLane { painter, s, tl, lane, .. } = *cl;
    let r = clip_rect(s, tl, lane, clip);
    if !dim && let Some(icon) = clip_gain_icon(s, tl, lane, clip) {
        let col = Color32::from_rgba_unmultiplied(255, 255, 255, 200);
        painter.line_segment([pos2(icon.center().x, icon.min.y), pos2(icon.center().x, icon.max.y)], Stroke::new(1.0, col));
        painter.rect_filled(Rect::from_center_size(pos2(icon.center().x, icon.center().y + 2.0), vec2(icon.width(), 3.0)), 1.0, col);
        let p = painter.with_clip_rect(r.intersect(lane));
        let label = p.layout_no_wrap(format!("{:+.1} dB", clip.gain_db), regular(9.5), Color32::WHITE);
        let at = pos2(icon.max.x + 3.0, icon.center().y - label.size().y * 0.5);
        let backing = Rect::from_min_size(at, label.size()).expand(2.0);
        p.rect_filled(backing, CornerRadius::same(3), Color32::from_rgb(32, 32, 36));
        p.galley(at, label, Color32::WHITE);
    }
    let ov = Color32::from_rgb(16, 16, 16);
    if let Some(tt) = clip_time_text(s, clip)
        && r.height() > 30.0
    {
        painter.with_clip_rect(r.intersect(lane)).text(pos2(r.min.x.max(lane.min.x) + 4.0, r.max.y - 7.0), Align2::LEFT_CENTER, tt, regular(9.0), ov);
    }
    if s.edit.flag("view.clip.effects_status") && s.edit.values.keys().any(|k| k.starts_with(&format!("clip_fx.{}.", clip.id.0))) {
        painter.text(pos2(r.max.x - 6.0, r.max.y - 7.0), Align2::RIGHT_CENTER, "FX", bold(9.0), Color32::from_rgb(250, 230, 120));
    }
    // Video names are drawn after thumbnails by `video_track::draw_lane`.
    if !clip.is_video() {
        draw_clip_labels(painter, s, tl, lane, clip);
    }
    if cut.left {
        painter.rect_filled(Rect::from_min_size(r.min, vec2(1.0, r.height())), 0.0, CLIP_OUTLINE);
    }
}

/// The fade curves, their midpoint handles and the crossfade partner's fade-out.
fn draw_fades(cl: &ClipLane<'_>, clip: &Clip, g: &ClipGeom<'_>) {
    let ClipLane { app, painter, s, track, tl, .. } = *cl;
    let ClipGeom { body_r, vis, x0, x1, body, dim, fade_in, fade_out, prev, .. } = *g;
    let fade_col = Color32::from_rgba_unmultiplied(255, 255, 255, 90);
    for (side, fade) in [(true, fade_in), (false, fade_out)] {
        if fade.len <= 0 {
            continue;
        }
        let (a, b) =
            if side { (x0, x_of(s, tl, clip.start.saturating_add(fade.len))) } else { (x_of(s, tl, clip.end().saturating_sub(fade.len)), x1) };
        let pts = fade_curve_points(fade, side, a, b, body_r, painter.ctx().pixels_per_point());
        painter.with_clip_rect(vis).add(Shape::line(pts, Stroke::new(1.2, fade_col)));
        let midpoint = fade_control_position(fade, a, b, body_r);
        let active = matches!(app.gesture, Some(Gesture::FadeCurve { clip: id, fade_in, .. }) if id == clip.id && fade_in == side);
        let hovered = painter.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|p| near_fade_midpoint(p, midpoint));
        if !dim && s.edit.tool == Tool::Smart && AutoParam::parse(&track.view).is_none() && b - a >= 32.0 && vis.contains(midpoint) {
            let col = Color32::from_rgba_unmultiplied(255, 255, 255, if active || hovered { 230 } else { 200 });
            painter.with_clip_rect(vis).circle(midpoint, 3.5, body, Stroke::new(1.0, col));
        }
    }
    // The fade-out of the clip this one crossfades with, drawn over the overlap.
    if let Some(c) = prev.filter(|c| c.fade_out.len > 0) {
        let (a, b) = (x_of(s, tl, c.end().saturating_sub(c.fade_out.len)), x_of(s, tl, c.end()));
        let pts = fade_curve_points(c.fade_out, false, a, b, body_r, painter.ctx().pixels_per_point());
        painter.with_clip_rect(vis).add(Shape::line(pts, Stroke::new(1.2, fade_col)));
    }
}

/// Optional clip overlays (View › Clip).
fn draw_clip_overlays(cl: &ClipLane<'_>, clip: &Clip, g: &ClipGeom<'_>) {
    let ClipLane { painter, s, clips, sorted, tl, on_top, .. } = *cl;
    let ClipGeom { r, .. } = *g;
    // Optional clip overlays (View › Clip).
    if s.edit.flag("view.clip.sync_point") && clip.sync_point > 0 {
        let x = x_of(s, tl, clip.start + clip.sync_point);
        painter.add(Shape::convex_polygon(
            vec![pos2(x - 4.0, r.max.y - 1.0), pos2(x + 4.0, r.max.y - 1.0), pos2(x, r.max.y - 7.0)],
            Color32::WHITE,
            Stroke::NONE,
        ));
        painter.line_segment([pos2(x, r.min.y), pos2(x, r.max.y)], Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 90)));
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
}

/// The clip's start (or original) time label for the overlays, when one is shown.
fn clip_time_text(s: &Session, clip: &Clip) -> Option<String> {
    if s.edit.flag("view.clip.time.current") {
        Some(s.format_position(clip.start, s.edit.main_counter))
    } else if s.edit.flag("view.clip.time.original") || s.edit.flag("view.clip.time.user") {
        clip.source().and_then(|src| s.source(src)).map(|src| {
            format_position(
                i64::try_from(src.time_reference).unwrap_or(0).saturating_add(clip.source_offset()).saturating_sub(s.timecode_start),
                TimeFormat::Timecode,
                s.sample_rate,
                &s.tempo,
                s.frame_rate,
                0,
                0,
            )
        })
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
/// Opaque backing keeps white labels readable over any clip or video thumbnail.
pub(super) const PILL_BG: Color32 = Color32::from_rgb(32, 32, 36);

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
