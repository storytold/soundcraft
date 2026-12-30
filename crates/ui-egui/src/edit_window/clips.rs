use super::drag::fade_drag_preview;
use super::input::{clip_gain_icon, near_fade_midpoint};
use super::layout::{sample_at, x_of};
use super::{
    Align2, Clip, ClipContent, Color32, CornerRadius, Gesture, GridValue, NoteValue, Pos2, Range, Rect, Samples, Session, Shape, SoundApp, Stroke,
    StrokeKind, TimeFormat, Tokens, Tool, Track, bold, clip_colors, pos2, regular, vec2,
};
use crate::spot::recorded_at;
use crate::theme::selected_body_over;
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
pub(crate) fn visible_grid(s: &Session, view: Range, max: usize) -> Vec<Samples> {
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

pub(crate) fn fade_curve_points(fade: soundcraft_model::Fade, fade_in: bool, a: f32, b: f32, body: Rect, pixels_per_point: f32) -> Vec<Pos2> {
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
pub(super) fn live_take_span(app: &SoundApp, len: Samples) -> Option<(Samples, Range)> {
    let (start, pass) = app.take_plan.as_ref().map_or((app.record_start, None), |plan| (plan.start, plan.pass));
    soundcraft_engine::io::live_span(start, pass, app.punch, len)
}

/// The take `track` is recording, drawn in red as it grows, as in Pro Tools.
pub(super) fn draw_live_take(app: &SoundApp, painter: &egui::Painter, s: &Session, track: &Track, tl: Rect, lane: Rect) {
    let Some(rec) = &app.recorder else { return };
    let Some(take) = rec.live_take(track.id) else { return };
    let block_len = soundcraft_playback::record::LIVE_BLOCK as f64 * s.sample_rate.as_f64() / f64::from(rec.sample_rate.max(1));
    let len = soundcraft_time::to_samples(take.first().map_or(0, Vec::len) as f64 * block_len);
    let Some((origin, span)) = live_take_span(app, len) else { return };
    // Under TrackPunch only where the track was punched in.
    let punches = app.take_plan.as_ref().and_then(|plan| plan.punches.as_ref());
    let on = punches.map_or_else(|| vec![span], |p| p.iter().filter(|(t, _)| *t == track.id).filter_map(|(_, r)| r.intersect(&span)).collect());
    for span in on {
        draw_live_span(painter, (s, track, tl, lane), (&take, block_len), (origin, span));
    }
}

/// One span of the take being recorded, as [`draw_live_take`].
fn draw_live_span(
    painter: &egui::Painter,
    (s, track, tl, lane): (&Session, &Track, Rect, Rect),
    (take, block_len): (&[Vec<(f32, f32)>], f64),
    (origin, span): (Samples, Range),
) {
    let r = Rect::from_min_max(pos2(x_of(s, tl, span.start), lane.min.y + 1.0), pos2(x_of(s, tl, span.end), lane.max.y - 1.0));
    let t = Tokens::current();
    let (body, _, wave) = clip_colors([t.rec.r(), t.rec.g(), t.rec.b()], false);
    painter.rect(r, CornerRadius::same(2), body, Stroke::new(1.0, Color32::from_rgb(10, 10, 10)), StrokeKind::Inside);
    if track.view != "blocks" {
        crate::waveform::draw_live(
            crate::waveform::Canvas { painter: &painter.with_clip_rect(r.intersect(lane)), s, tl },
            origin as f64,
            block_len,
            take,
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
        draw_midi_notes(canvas, r, Range::new(live.start, live.shown.end), &notes, pitches, wave, false);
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
    pitches: (u8, u8),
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
fn midi_pitch_span<'a>(notes: impl Iterator<Item = &'a soundcraft_midi::Note>) -> (u8, u8) {
    let (lo, hi) = notes.fold((127u8, 0u8), |(lo, hi), n| (lo.min(n.pitch), hi.max(n.pitch)));
    if lo > hi { (48, 72) } else { (lo.saturating_sub(2), hi.saturating_add(2)) }
}

/// `cut`: how the clip meets its neighbours in its playlist (see [`clip_cuts`]).
pub(super) fn draw_clip(cl: &ClipLane<'_>, clip: &Clip, cut: ClipCut, dim: bool) {
    let ClipLane { app, painter, s, track, tl, lane, backdrop, .. } = *cl;
    let r = clip_rect(s, tl, lane, clip);
    let (x0, x1) = (r.min.x, r.max.x);
    let range = super::tracks::shown_selection(app, s, track);
    let selected = s.edit.selected_clips.contains(&clip.id) || range.is_some_and(|sel| sel.start <= clip.start && sel.end >= clip.end());
    let greyed = clip.muted || dim;
    let color = clip.color.unwrap_or_else(|| {
        match app.engine.prefs.choice("clip_colors") {
            1 => usize::try_from(clip.id.0).ok().and_then(|n| soundcraft_model::TRACK_COLORS.get(n % soundcraft_model::TRACK_COLORS.len())).copied(),
            2 => Some([128, 128, 128]),
            _ => None,
        }
        .unwrap_or(track.color)
    });
    let paint = |selected: bool| {
        let (mut body, _, mut wave) = clip_colors(color, selected);
        if greyed {
            body = body.gamma_multiply(0.45);
            wave = Color32::from_rgb(70, 70, 70);
        }
        // See-through, a selected body is lifted against the lane under it, so its waveform
        // still reads on what shows.
        let body = match s.edit.flag("view.clip.transparency") {
            true if selected && !greyed => selected_body_over(color, backdrop, CLIP_TRANSPARENCY),
            true => body.gamma_multiply(CLIP_TRANSPARENCY),
            false => body,
        };
        (body, wave)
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
    let (body, wave) = paint(selected);
    let mut g =
        ClipGeom { r, body_r, vis, x0, x1, body, wave, selected, dim, fade_in, fade_out, prev, cut, pitches, covered: None, covered_body: body };
    // A clip the selection covers only in part is drawn in up to three side-by-side parts, the
    // covered one in the selected colours, so every point of it is painted once: it looks the
    // same as a clip the selection covers whole, transparency included. Muted and dimmed clips keep
    // their grey look; the selection's edge marks them.
    let part = range.filter(|sel| !selected && !greyed && sel.overlaps(&clip.range())).map(|sel| {
        // Both neighbours clip at the same physical pixel, so they meet with no seam or overlap.
        let ppp = painter.ctx().pixels_per_point();
        let snap = |x: f32| (x * ppp).round() / ppp;
        (snap(x_of(s, tl, sel.start).max(x0)), snap(x_of(s, tl, sel.end).min(x1)))
    });
    g.covered = match part {
        Some((a, b)) if b > a => {
            g.covered_body = paint(true).0;
            Some((a, b))
        }
        _ if selected && !greyed => Some((x0, x1)),
        _ => None,
    };
    match part {
        Some((a, b)) if b > a => {
            for (from, to, covered) in [(x0, a, false), (a, b, true), (b, x1, false)] {
                if to <= from {
                    continue;
                }
                let seg = Rect::from_x_y_ranges(from..=to, r.y_range());
                let clipped = painter.with_clip_rect(painter.clip_rect().intersect(seg));
                let (body, wave) = paint(covered);
                draw_clip_body(&clipped, r, cut, body);
                let cl = ClipLane { painter: &clipped, ..*cl };
                draw_clip_content(&cl, clip, &ClipGeom { vis: vis.intersect(seg), body, wave, selected: covered, ..g });
            }
        }
        _ => {
            draw_clip_body(painter, r, cut, body);
            draw_clip_content(cl, clip, &g);
        }
    }
    draw_crossfade_tail(cl, &g);
    draw_gain_line(cl, clip, &g);
    draw_fades(cl, clip, &g);
    draw_clip_overlays(cl, clip, &g);
}

/// How opaque a clip body is with Clip Transparency on.
pub(super) const CLIP_TRANSPARENCY: f32 = 0.55;

/// The clip's filled body and outline. With a cut on the right, the single line between the two
/// clips is drawn by the next one.
fn draw_clip_body(painter: &egui::Painter, r: Rect, cut: ClipCut, body: Color32) {
    let corners = cut.corners();
    let outline = Stroke::new(1.0, CLIP_OUTLINE);
    if cut.right {
        // Stroke past our right edge and clip it away.
        painter.rect_filled(r, corners, body);
        let past = Rect::from_min_max(r.min, pos2(r.max.x + 2.0, r.max.y));
        painter.with_clip_rect(painter.clip_rect().intersect(r)).rect_stroke(past, corners, outline, StrokeKind::Inside);
    } else {
        painter.rect(r, corners, body, outline, StrokeKind::Inside);
    }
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
                text_pill(
                    &painter.with_clip_rect(painter.clip_rect().intersect(body_r)),
                    body_r.center(),
                    Align2::CENTER_CENTER,
                    crate::localization::text("media offline").to_owned(),
                    regular(10.0),
                    Color32::WHITE,
                );
            }
        }
        ClipContent::Video { .. } => {} // thumbnails: video_track::draw_lane
        ClipContent::Midi { sequence } => {
            let canvas = crate::waveform::Canvas { painter: &painter.with_clip_rect(vis), s, tl };
            draw_midi_notes(canvas, body_r, clip.range(), &[&sequence.notes], g.pitches, wave, selected);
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
    (lo, hi): (u8, u8),
    wave: Color32,
    selected: bool,
) {
    let crate::waveform::Canvas { painter: p, s, tl } = canvas;
    let vis = p.clip_rect();
    let range = f32::from(hi.saturating_sub(lo).max(1));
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
        let y = body_r.max.y - 3.0 - (f32::from(n.pitch.saturating_sub(lo)) / range) * (body_r.height() - 6.0);
        let nh = ((body_r.height() - 6.0) / range).clamp(1.5, 6.0);
        let vcol = if crate::theme::is_light() {
            Color32::from_rgb(20, 20 + crate::pref_hooks::note_shade(n.velocity), 40)
        } else {
            wave.gamma_multiply(0.5 + f32::from(crate::pref_hooks::note_shade(n.velocity)) / 254.0)
        };
        p.rect_filled(
            Rect::from_min_max(pos2(nx0, y - nh * 0.5), pos2(nx1, y + nh * 0.5)),
            1.0,
            if selected { Color32::from_rgb(16, 16, 16) } else { vcol },
        );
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
        let tail = |selected: bool| {
            if prev.muted || dim { Color32::from_rgb(70, 70, 70) } else { crate::theme::crossfade_tail(prev.color.unwrap_or(track.color), selected) }
        };
        // The tail takes the colours of the part of this clip it lies over.
        for (from, to, selected) in g.spans() {
            let part = Rect::from_x_y_ranges(from.max(xf.min.x)..=to.min(xf.max.x), xf.y_range());
            if part.width() > 0.0 {
                let canvas = crate::waveform::Canvas { painter: &painter.with_clip_rect(painter.clip_rect().intersect(part)), s, tl };
                crate::waveform::draw(canvas, prev, audio, track.channels(), body_r, tail(selected));
            }
        }
    }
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
    let galley = painter.layout_no_wrap(format!("{:+.1} dB", clip.gain_db), regular(9.5), Color32::WHITE);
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
        curve(fade_curve_points(fade, side, a, b, body_r, painter.ctx().pixels_per_point()));
        let midpoint = fade_control_position(fade, a, b, body_r);
        let active = matches!(app.gesture, Some(Gesture::FadeCurve { clip: id, fade_in, .. }) if id == clip.id && fade_in == side);
        let hovered = painter.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|p| near_fade_midpoint(p, midpoint));
        if !dim && s.edit.tool == Tool::Smart && soundcraft_model::parse_auto_param(&track.view).is_none() && b - a >= 32.0 && vis.contains(midpoint)
        {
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
    let ClipGeom { r, cut, dim, .. } = *g;
    // Optional clip overlays (View › Clip).
    let ov = Color32::from_rgb(16, 16, 16);
    if s.edit.flag("view.clip.sync_point") && clip.sync_point > 0 {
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
    if !clip.is_video() && !matches!(clip.content, ClipContent::Midi { .. }) {
        draw_channel_labels(cl, clip, r);
    }
    let scene = clip.source().filter(|_| s.edit.flag("view.clip.scene_take")).and_then(|c| soundcraft_engine::scene_take::of(s, c));
    let said: Vec<String> = scene.map(str::to_owned).into_iter().chain(processing_state(s, clip)).collect();
    if !said.is_empty() {
        draw_processing(cl, r, &said.join(" · "));
    }
    if let Some(notes) = cl.app.ara_notes.get(&cl.track.id).and_then(|n| n.get(&clip.id.0)) {
        draw_notes(cl, r, notes);
    }
    if cut.left {
        // The cut's one line, on top of the waveform so it runs the full height.
        painter.rect_filled(Rect::from_min_size(r.min, vec2(1.0, r.height())), 0.0, CLIP_OUTLINE);
    }
}

const NOTE_COLOR: Color32 = Color32::from_rgb(255, 176, 64);

/// The notes an ARA plugin found in the clip, higher ones higher, over its waveform. Sounds without a pitch are ticks at the
/// bottom.
fn draw_notes(cl: &ClipLane<'_>, r: Rect, notes: &[soundcraft_dsp::ara::AraNote]) {
    let ClipLane { painter, s, tl, .. } = *cl;
    let seen = painter.clip_rect().intersect(r);
    if !seen.is_positive() {
        return;
    }
    let painter = painter.with_clip_rect(seen);
    let pitches = notes.iter().filter_map(|n| n.pitch);
    let (low, high) = pitches.fold((f32::MAX, f32::MIN), |(l, h), p| (l.min(p), h.max(p)));
    // At least an octave, so that one held note isn't as high as the clip.
    let (middle, half) = ((low + high) * 0.5, ((high - low) * 0.5).max(6.0) + 1.0);
    let body = r.shrink2(egui::vec2(0.0, (r.height() * 0.12).min(16.0)));
    let step = body.height() / (2.0 * half);
    let rate = s.sample_rate.as_f64();
    let x = |seconds: f64| x_of(s, tl, (seconds * rate).round() as Samples);
    for n in notes {
        let (from, to) = (x(n.start), x(n.start + n.length));
        if to < seen.min.x || from > seen.max.x {
            continue;
        }
        let color = NOTE_COLOR.gamma_multiply(0.55 + 0.45 * n.level);
        let Some(pitch) = n.pitch else {
            painter.vline(from, body.max.y - body.height() * 0.2..=body.max.y, Stroke::new(1.5, color));
            continue;
        };
        let y = body.center().y - (pitch - middle) * step;
        let bar = Rect::from_min_max(pos2(from, y - step.clamp(2.0, 12.0) * 0.5), pos2(to.max(from + 2.0), y + step.clamp(2.0, 12.0) * 0.5));
        painter.rect(bar, 1.5, color, Stroke::new(1.0, Color32::from_black_alpha(140)), egui::StrokeKind::Inside);
        if bar.width() > 26.0 && step > 5.0 {
            let name = soundcraft_midi::note_name(pitch.round().clamp(0.0, 127.0) as u8);
            painter.text(pos2(bar.min.x + 3.0, y), Align2::LEFT_CENTER, name, regular(8.5), Color32::BLACK);
        }
    }
}

/// What was done to `clip`'s sound while it plays, for View › Clip › Processing State; none when it plays as recorded.
fn processing_state(s: &Session, clip: &Clip) -> Option<String> {
    if !s.edit.flag("view.clip.processing_state") {
        return None;
    }
    let mut said = Vec::new();
    if (clip.stretch - 1.0).abs() > 1e-6 {
        said.push(crate::localized_format!("Stretched {percent} %", percent = format!("{:.0}", clip.stretch * 100.0)));
    }
    let warp = format!("elastic.{}.", clip.id.0);
    if s.edit.values.range(warp.clone()..).next().is_some_and(|(k, _)| k.starts_with(&warp)) {
        said.push(crate::localization::text("Warped").to_owned());
    }
    if clip.loop_id.is_some() {
        said.push(crate::localization::text("Looped").to_owned());
    }
    if clip.gain_db.abs() > 0.01 || !clip.gain_env.is_empty() {
        said.push(crate::localization::text("Clip gain").to_owned());
    }
    (!said.is_empty()).then(|| said.join(" · "))
}

/// The processing state on a pill under the name's.
fn draw_processing(cl: &ClipLane<'_>, r: Rect, state: &str) {
    if r.height() < 3.0 * PILL_HEIGHT + 8.0 || r.width() < 40.0 {
        return;
    }
    let at = pos2(r.min.x.max(cl.lane.min.x) + PILL_INSET, r.min.y + 2.0 * PILL_INSET + PILL_HEIGHT * 1.5);
    text_pill(&cl.painter.with_clip_rect(cl.painter.clip_rect().intersect(r)), at, Align2::LEFT_CENTER, state.to_owned(), regular(9.0), FX_MARK);
}

/// Each channel's part of a clip's height: its name (View › Clip › Channel Name), and the clip's name again on all but the
/// first (Display on All Channels).
fn draw_channel_labels(cl: &ClipLane<'_>, clip: &Clip, r: Rect) {
    let ClipLane { painter, s, track, lane, .. } = *cl;
    let n = track.channels().max(1);
    let (names, all) = (s.edit.flag("view.clip.channel_name"), s.edit.flag("view.clip.all_channels") && s.edit.flag("view.clip.name"));
    let h = r.height() / n as f32;
    if !(names || all) || h < PILL_HEIGHT + 4.0 || r.width() < 24.0 {
        return;
    }
    let p = painter.with_clip_rect(painter.clip_rect().intersect(r));
    let left = r.min.x.max(lane.min.x) + PILL_INSET;
    for c in 0..n {
        let top = r.min.y + h * c as f32;
        if all && c > 0 {
            text_pill(&p, pos2(left, top + PILL_INSET + PILL_HEIGHT * 0.5), Align2::LEFT_CENTER, clip.name.clone(), bold(10.0), Color32::WHITE);
        }
        if names && n > 1 {
            let at = pos2(r.max.x.min(lane.max.x) - PILL_INSET, top + h * 0.5);
            text_pill(&p, at, Align2::RIGHT_CENTER, track.format.channel_label(c), bold(9.0), Color32::WHITE);
        }
    }
}

/// While clips are dragged to `lane`: what they will cover there (View › Clip › Overwrite Indicator), and whether they move or
/// are copied (Copy/Move Indicators).
pub(super) fn draw_drop_marks(cl: &ClipLane<'_>, landing: &[Clip], copy: bool, moving: &std::collections::HashSet<soundcraft_model::ClipId>) {
    let ClipLane { painter, s, clips, tl, lane, .. } = *cl;
    // Shuffle pushes clips along instead of covering them.
    if s.edit.flag("view.clip.overwrite_indicator") && s.edit.edit_mode != soundcraft_model::EditMode::Shuffle {
        for there in clips.iter().filter(|c| copy || !moving.contains(&c.id)) {
            for l in landing.iter().filter(|l| l.range().overlaps(&there.range())) {
                let (a, b) = (l.start.max(there.start), l.end().min(there.end()));
                let r = Rect::from_min_max(pos2(x_of(s, tl, a), lane.min.y + 1.0), pos2(x_of(s, tl, b).max(x_of(s, tl, a) + 2.0), lane.max.y - 1.0));
                let p = painter.with_clip_rect(painter.clip_rect().intersect(r));
                painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(220, 40, 40, 90));
                let mut x = r.min.x.max(lane.min.x - r.height()) - r.height();
                while x < r.max.x.min(lane.max.x) {
                    p.line_segment([pos2(x, r.max.y), pos2(x + r.height(), r.min.y)], Stroke::new(1.5, Color32::from_rgb(235, 70, 70)));
                    x += 10.0;
                }
            }
        }
    }
    if s.edit.flag("view.clip.copy_move_indicators") {
        for l in landing {
            let r = clip_rect(s, tl, lane, l);
            let said = format!("{} {}", if copy { "+" } else { "→" }, crate::localization::text(if copy { "Copy" } else { "Move" }));
            let at = pos2(r.min.x.max(lane.min.x) + PILL_INSET, r.max.y - PILL_INSET - PILL_HEIGHT * 0.5);
            text_pill(painter, at, Align2::LEFT_CENTER, said, bold(10.0), Color32::WHITE);
        }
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

/// `text` in `ink` on a dark pill like the name's, placed by `align` at `at`, so it reads on any
/// clip body.
fn text_pill(painter: &egui::Painter, at: Pos2, align: Align2, text: String, font: egui::FontId, ink: Color32) {
    let galley = painter.layout_no_wrap(text, font, ink);
    let rect = align.anchor_size(at, galley.size() + vec2(2.0 * PILL_PAD, 2.0));
    painter.rect_filled(rect, CornerRadius::same(3), PILL_BG);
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
