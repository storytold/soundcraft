//! Clip waveforms, drawn per physical pixel, or as a line through the samples at the sample level.

#[cfg(all(feature = "waveform-gpu", not(target_arch = "wasm32")))]
use crate::waveform_appearance::gpu_coverage;
#[cfg(all(feature = "waveform-gpu", not(target_arch = "wasm32")))]
pub use crate::waveform_appearance::gpu_coverage::install as install_gpu_coverage;
use crate::waveform_appearance::{
    WaveformStyle,
    grid_mask::GridMask,
    peak_smoothing::{self, Span},
    pixel_coverage::{self, Edge, Segment},
};
use craft_audio::peaks::Peaks;
use egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};

use soundcraft_model::{Clip, Session, SourceAudio};
use soundcraft_time::Samples;
use std::sync::Arc;

mod detail;

pub(crate) use detail::sweep;

/// Where to draw: the painter, the session and the timeline rect that maps samples to x.
#[derive(Clone, Copy)]
pub struct Canvas<'a> {
    pub painter: &'a Painter,
    pub s: &'a Session,
    pub tl: Rect,
}

/// Draw a clip's audio across `body`, one band per channel, `channels` of them at most.
pub fn draw(canvas: Canvas<'_>, clip: &Clip, audio: &SourceAudio, channels: usize, body: Rect, wave: Color32) {
    draw_with_paint(canvas, clip, audio, channels, body, WavePaint { color: wave, style: None, mask: None });
}

pub(crate) struct WavePaint<'a> {
    pub color: Color32,
    pub style: Option<WaveformStyle>,
    pub mask: Option<&'a mut GridMask>,
}

impl WavePaint<'_> {
    fn mesh(&mut self, painter: &Painter, mesh: Mesh) {
        if let Some(mask) = &mut self.mask {
            mask.add(&mesh, painter.clip_rect());
        }
        painter.add(Shape::mesh(mesh));
    }
}

pub(crate) fn draw_with_paint(canvas: Canvas<'_>, clip: &Clip, audio: &SourceAudio, channels: usize, body: Rect, mut paint: WavePaint<'_>) {
    let plain = soundcraft_mix::without_bypassed_gain(canvas.s, clip);
    let clip = plain.as_ref().unwrap_or(clip);
    if let Some(st) = soundcraft_mix::streamed(audio) {
        streamed(canvas, clip, &st, channels, body, &mut paint);
        return;
    }
    for (ch, band) in bands(body, channels.min(audio.peaks.len()).max(1)).enumerate() {
        channel(canvas, clip, audio, ch, band, &mut paint);
    }
}

/// The highest level around timeline position `at` of the audio `clip` plays there on a track of `channels`, 1.0 being full
/// scale, with the clip's gain and fades. `None` where the clip has no audio.
pub(crate) fn peak_at(ctx: &egui::Context, s: &Session, clip: &Clip, channels: usize, at: Samples) -> Option<f32> {
    /// Long enough to hold a whole wave of a low note, so that the level does not jump between its zero crossings.
    const SECONDS: f64 = 0.025;
    let soundcraft_model::ClipContent::Audio { source, .. } = &clip.content else { return None };
    let audio = s.pool.get(*source)?;
    let plain = soundcraft_mix::without_bypassed_gain(s, clip);
    let clip = plain.as_ref().unwrap_or(clip);
    let timing = Timing::of(clip);
    // Only what the clip plays: past its edges the file can go on with something louder.
    let half = SECONDS / 2.0 * f64::from(s.sample_rate.hz());
    let played = [clip.start as f64, clip.end().saturating_sub(1) as f64];
    let [start, end] = [(at as f64 - half).max(played[0]), (at as f64 + half).min(played[1])].map(|pos| timing.frame(pos));
    let cols = Columns { count: 1, step: (end - start).max(f64::MIN_POSITIVE), overlap: 0.0 };
    // A mono track plays and draws only the first channel of a stereo file.
    let channels = channels.max(1);
    let spans: Vec<Option<(f32, f32)>> = if let Some(st) = soundcraft_mix::streamed(audio) {
        streamed_ranges(ctx, &st, channels, [start, end], played.map(|pos| timing.frame(pos)))
    } else {
        (0..audio.peaks.len().min(channels))
            .filter_map(|ch| Some((audio.channel(ch)?, audio.peaks.get(ch)?)))
            .flat_map(|(samples, peaks)| sample_spans(samples, peaks, start, cols, false))
            .collect()
    };
    let peak = spans.into_iter().flatten().map(|(lo, hi)| lo.abs().max(hi.abs())).reduce(f32::max)?;
    Some(peak * clip.gain_at(at.saturating_sub(clip.start).clamp(0, clip.length.max(0))))
}

/// The (low, high) of the first `channels` of audio played from disk in the frames from..=to, of which a clip plays
/// first..=last. The overview's runs can reach past the clip's edge. There the samples are read, and until they are, only
/// the runs that are all in the clip count.
fn streamed_ranges(
    ctx: &egui::Context,
    st: &Arc<soundcraft_mix::StreamedAudio>,
    channels: usize,
    [from, to]: [f64; 2],
    [first, last]: [f64; 2],
) -> Vec<Option<(f32, f32)>> {
    const RUN: usize = soundcraft_mix::OVERVIEW_FRAMES;
    const BLOCK: usize = detail::BLOCK as usize;
    let frames = usize::try_from(st.frames()).unwrap_or(usize::MAX);
    // Rounded, as a stretched clip's first frame can come out a hair before it.
    let (a, b) = (from.round().max(0.0) as usize, (to.max(0.0) as usize).saturating_add(1).min(frames));
    let (first, end) = (first.round().max(0.0) as usize, (last.max(0.0) as usize).saturating_add(1).min(frames));
    if a >= b {
        return Vec::new();
    }
    let (i, j) = (a / RUN, b.div_ceil(RUN));
    let inside = i * RUN >= first && (j * RUN).min(frames) <= end;
    let detail = (!inside).then(|| detail::Detail::gather(ctx, st, 1.0, a as f64, (b - 1) as f64));
    let runs = if inside { i..j } else { a.div_ceil(RUN)..if b == frames { j } else { b / RUN } };
    let range = |(lo, hi): (f32, f32), &(l, h): &(f32, f32)| (lo.min(l), hi.max(h));
    let none = (f32::INFINITY, f32::NEG_INFINITY);
    let overviews = st.overview().iter().take(channels).enumerate();
    overviews
        .map(|(ch, overview)| {
            let samples = detail.as_ref().and_then(|detail| {
                (a / BLOCK..=(b - 1) / BLOCK).try_fold(none, |found, block| {
                    let chunk = detail.block(block as u64)?;
                    let start = chunk.start as usize;
                    let part = chunk.samples(ch)?.get(a.max(block * BLOCK) - start..b.min((block + 1) * BLOCK) - start)?;
                    Some(part.iter().fold(found, |found, &v| range(found, &(v, v))))
                })
            });
            let (lo, hi) = samples.or_else(|| Some(overview.get(runs.clone())?.iter().fold(none, range)))?;
            (lo <= hi).then_some((lo, hi))
        })
        .collect()
}

/// How many channel bands [`draw`] splits `audio` into.
pub fn lanes(audio: &SourceAudio) -> usize {
    soundcraft_mix::streamed(audio).map_or(audio.peaks.len(), |st| st.channels())
}

/// Columns to sum up: how many, how far apart they start and how far each reaches into the next.
#[derive(Clone, Copy)]
struct Columns {
    count: usize,
    step: f64,
    overlap: f64,
}

/// One channel summed up in runs of `len` frames, the last one shorter in audio of `frames`.
#[derive(Clone, Copy)]
struct Runs<'a> {
    ranges: &'a [(f32, f32)],
    /// The mean square of each run.
    power: &'a [f32],
    len: usize,
    frames: u64,
}

impl Runs<'_> {
    /// The (low, high) of the runs under each column, the first starting at frame `start`; with
    /// `power`, their RMS either side of zero.
    fn spans(&self, start: f64, cols: Columns, power: bool) -> Vec<Option<(f32, f32)>> {
        let len = self.len as f64;
        (0..cols.count)
            .map(|c| {
                let a = start + c as f64 * cols.step;
                let (i, j) = ((a / len).floor().max(0.0) as usize, ((a + cols.step + cols.overlap) / len).ceil().max(0.0) as usize);
                let (lo, hi) = if power {
                    // The RMS of the runs under the column, as the in-memory power view draws it.
                    let rms = self.mean_power(i, j)?.sqrt();
                    (-rms, rms)
                } else {
                    self.ranges
                        .get(i..j.min(self.ranges.len()))?
                        .iter()
                        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), b| (lo.min(b.0), hi.max(b.1)))
                };
                (lo <= hi).then_some((lo, hi))
            })
            .collect()
    }

    /// The mean power of runs `first..end`, each weighted by its frames.
    fn mean_power(&self, first: usize, end: usize) -> Option<f32> {
        let len = self.len as u64;
        let runs = self.power.get(first..end.min(self.power.len()))?;
        let (sum, weight) = runs.iter().enumerate().fold((0.0, 0.0), |(sum, weight), (k, &m)| {
            let w = self.frames.saturating_sub((first + k) as u64 * len).min(len) as f64;
            (sum + f64::from(m) * w, weight + w)
        });
        (weight > 0.0).then_some((sum / weight) as f32)
    }
}

/// The (low, high) of `samples` under each column, the first starting at sample `start`; with
/// `power`, their RMS either side of zero.
fn sample_spans(samples: &[f32], peaks: &Peaks, start: f64, cols: Columns, power: bool) -> Vec<Option<(f32, f32)>> {
    let Columns { count, step, overlap } = cols;
    if power {
        peaks.rms_spans(samples, start, step, overlap, count).into_iter().map(|r| r.map(|r| (-r, r))).collect()
    } else {
        peaks.spans(samples, start, step, overlap, count)
    }
}

/// Which frame of its file a clip plays at each timeline position.
#[derive(Clone, Copy)]
struct Timing {
    /// Where the file's first frame would play.
    origin: f64,
    /// Timeline samples each frame plays for.
    stretch: f64,
}

impl Timing {
    fn of(clip: &Clip) -> Timing {
        // As the mixer reads it: a ratio it can't play, or one this near to 1, plays as 1.
        let stretched = clip.stretch.is_finite() && clip.stretch > 0.0 && (clip.stretch - 1.0).abs() >= 1e-9;
        let stretch = if stretched { clip.stretch } else { 1.0 };
        Timing { origin: clip.start as f64 - clip.source_offset() as f64 * stretch, stretch }
    }

    fn frame(self, pos: f64) -> f64 {
        (pos - self.origin) / self.stretch
    }

    fn pos(self, frame: usize) -> f64 {
        self.origin + frame as f64 * self.stretch
    }

    /// The grid's columns, in frames.
    fn columns(self, g: &Grid) -> Columns {
        Columns { count: g.cols, step: g.step / self.stretch, overlap: g.overlap() / self.stretch }
    }

    /// The frames from..to that the line at the sample level goes through: those on screen and one
    /// past each edge.
    fn on_screen(self, g: &Grid) -> (usize, usize) {
        let first = self.frame(g.pos_at(g.vis.min.x)).floor().max(0.0) as usize;
        let last = self.frame(g.pos_at(g.vis.max.x)).ceil() as usize;
        (first.saturating_sub(1), last.saturating_add(2))
    }
}

fn peak_columns(timing: Timing, g: &Grid, style: Option<WaveformStyle>, power: bool) -> (f64, Columns) {
    let mut cols = timing.columns(g);
    let window = g.peak_window(style, power);
    cols.overlap = (window - g.step) / timing.stretch;
    (timing.frame((g.k0 + 0.5) * g.step - window * 0.5), cols)
}
/// Draw audio played from disk: from the detail read for the part on screen where there is some,
/// else from the overview.
fn streamed(canvas: Canvas<'_>, clip: &Clip, st: &Arc<soundcraft_mix::StreamedAudio>, channels: usize, body: Rect, paint: &mut WavePaint<'_>) {
    let Canvas { painter, s, tl } = canvas;
    let Some(g) = Grid::for_wave(painter, s, tl, body, paint.style) else { return };
    let timing = Timing::of(clip);
    let (start, cols) = peak_columns(timing, &g, paint.style, s.edit.flag("waveform.power"));
    let (from, to) = (start.floor(), (start + cols.count as f64 * cols.step + cols.overlap).ceil());
    // The sample-level line also draws one neighbour past each visible edge.
    let (from, to) = if cols.step <= 1.0 {
        let (first, last) = timing.on_screen(&g);
        (from.min(first as f64), to.max(last as f64))
    } else {
        (from, to)
    };
    let detail = detail::Detail::gather(painter.ctx(), st, g.spp / timing.stretch, from, to);
    let overviews = st.overview().iter().zip(st.power());
    for (ch, ((ranges, power), band)) in overviews.zip(bands(body, channels.min(st.channels()).max(1))).enumerate() {
        let Some(g) = Grid::for_wave(painter, s, tl, band, paint.style) else { continue };
        let runs = Runs { ranges, power, len: soundcraft_mix::OVERVIEW_FRAMES, frames: st.frames() };
        streamed_channel(canvas, clip, &g, ch, runs, &detail, paint);
    }
}

fn streamed_channel(canvas: Canvas<'_>, clip: &Clip, g: &Grid, ch: usize, overview: Runs<'_>, detail: &detail::Detail, paint: &mut WavePaint<'_>) {
    let show_power = canvas.s.edit.flag("waveform.power");
    let timing = Timing::of(clip);
    let (start, all) = peak_columns(timing, g, paint.style, show_power);
    let line = all.step <= 1.0;
    let mut spans = Vec::with_capacity(g.cols);
    while spans.len() < g.cols {
        // The columns that start in one block are drawn from one chunk.
        let c = spans.len();
        let a = start + c as f64 * all.step;
        let block = (a.max(0.0) / detail::BLOCK as f64) as u64;
        let end = (block + 1) as f64 * detail::BLOCK as f64;
        let count = (((end - a) / all.step).ceil().max(1.0) as usize).min(g.cols - c);
        let cols = Columns { count, ..all };
        match detail.block(block) {
            // Drawn as a line below.
            Some(chunk) if line && chunk.samples(ch).is_some() => spans.resize(c + count, None),
            Some(chunk) => spans.extend(chunk.spans(ch, a, cols, show_power)),
            None => spans.extend(overview.spans(a, cols, show_power)),
        }
    }
    if spans.iter().any(Option::is_some) {
        paint_spans(canvas, clip, g, &spans, paint);
    }
    if line {
        let (first, last) = timing.on_screen(g);
        let mut points: Vec<(usize, f32)> = Vec::new();
        for block in first as u64 / detail::BLOCK..=last as u64 / detail::BLOCK {
            let from = (block * detail::BLOCK) as usize;
            match detail.block(block).and_then(|chunk| Some((chunk.start as usize, chunk.samples(ch)?))) {
                Some((start, samples)) => {
                    let (a, b) = (first.max(from) - start, (last.min(from + detail::BLOCK as usize) - start).min(samples.len()));
                    points.extend(samples.get(a..b).unwrap_or_default().iter().zip(start + a..).map(|(&v, i)| (i, v)));
                }
                None => sample_line(canvas, clip, g, std::mem::take(&mut points), paint),
            }
        }
        sample_line(canvas, clip, g, points, paint);
    }
}

/// The gain drawn at timeline position `pos`: the clip's, times the waveform zoom.
fn gain(s: &Session, clip: &Clip, pos: f64) -> f32 {
    clip.gain_at((pos as Samples).saturating_sub(clip.start).min(clip.length).max(0)) * s.edit.zoom.waveform_zoom
}

/// Draw `points`, (sample, value) pairs in order, as a line.
fn sample_line(canvas: Canvas<'_>, clip: &Clip, g: &Grid, points: impl IntoIterator<Item = (usize, f32)>, paint: &mut WavePaint<'_>) {
    let timing = Timing::of(clip);
    let points: Vec<_> = points
        .into_iter()
        .map(|(i, v)| {
            let pos = timing.pos(i);
            pos2(g.x_at(pos), g.cy - level(v * gain(canvas.s, clip, pos)) * g.half)
        })
        .collect();
    if !points.is_empty() {
        let painter = canvas.painter;
        let sample_ink = paint.color;
        if let Some(style) = paint.style {
            let mut mesh = Mesh::default();
            let feather = if style.pixel_coverage { g.px } else { 0.0 };
            stroke_path(&mut mesh, &points, Stroke::new(g.weight, sample_ink), feather);
            paint.mesh(&painter.with_clip_rect(g.vis), mesh);
        } else if paint.mask.is_some() {
            let mut mesh = Mesh::default();
            stroke_path(&mut mesh, &points, Stroke::new(g.weight, sample_ink), g.px);
            paint.mesh(painter, mesh);
        } else {
            painter.add(Shape::line(points, Stroke::new(g.weight, sample_ink)));
        }
    }
}

/// Draw the (low, high) of each of the grid's columns.
fn paint_spans(canvas: Canvas<'_>, clip: &Clip, g: &Grid, spans: &[Option<(f32, f32)>], paint: &mut WavePaint<'_>) {
    let Canvas { painter, s, .. } = canvas;
    let (rectified, outlines) = (s.edit.flag("waveform.rectified"), s.edit.flag("waveform.outlines"));
    let base = g.cy + g.half;
    let mut ys: Vec<Span> = spans
        .iter()
        .enumerate()
        .map(|(c, span)| {
            let (lo, hi) = (*span)?;
            let k = gain(s, clip, (g.k0 + c as f64 + 0.5) * g.step);
            Some(if rectified {
                (base - level(lo.abs().max(hi.abs()) * k) * g.half * 2.0, base)
            } else {
                (g.cy - level(hi * k) * g.half, g.cy - level(lo * k) * g.half)
            })
        })
        .collect();
    if !s.edit.flag("waveform.power") && paint.style.is_some_and(|st| st.smooth_envelope) {
        peak_smoothing::smooth_columns(&mut ys, g.step / Timing::of(clip).stretch);
    }
    g.paint_wave(painter, &ys, outlines, rectified, paint.color, paint);
}

fn bands(body: Rect, n: usize) -> impl Iterator<Item = Rect> {
    let h = body.height() / n as f32;
    (0..n).map(move |k| Rect::from_min_size(pos2(body.min.x, body.min.y + h * k as f32), vec2(body.width(), h)))
}

fn channel(canvas: Canvas<'_>, clip: &Clip, audio: &SourceAudio, ch: usize, band: Rect, paint: &mut WavePaint<'_>) {
    let Canvas { painter, s, tl } = canvas;
    let (Some(samples), Some(peaks)) = (audio.channel(ch), audio.peaks.get(ch)) else { return };
    let Some(g) = Grid::for_wave(painter, s, tl, band, paint.style) else { return };
    let timing = Timing::of(clip);
    let power = s.edit.flag("waveform.power");
    let (start, cols) = peak_columns(timing, &g, paint.style, power);
    if cols.step <= 1.0 {
        let (from, to) = timing.on_screen(&g);
        sample_line(canvas, clip, &g, samples.get(from..samples.len().min(to)).unwrap_or_default().iter().zip(from..).map(|(&v, i)| (i, v)), paint);
        return;
    }
    let spans = sample_spans(samples, peaks, start, cols, power);
    paint_spans(canvas, clip, &g, &spans, paint);
}

/// Draw a take while it records across `body`, one band per channel: `blocks` holds each channel's
/// (min, max) per block of input frames, the blocks `block_len` timeline samples long from
/// timeline position `origin`.
pub fn draw_live(canvas: Canvas<'_>, origin: f64, block_len: f64, blocks: &[Vec<(f32, f32)>], body: Rect, wave: Color32) {
    let Canvas { painter, s, tl } = canvas;
    let zoom = s.edit.zoom.waveform_zoom;
    for (blocks, band) in blocks.iter().zip(bands(body, blocks.len())) {
        let Some(g) = Grid::new(painter, s, tl, band) else { continue };
        let ys: Vec<Option<(f32, f32)>> = (0..g.cols)
            .map(|c| {
                let a = g.start() + c as f64 * g.step - origin;
                let (i, j) = ((a / block_len).floor().max(0.0) as usize, ((a + g.step + g.overlap()) / block_len).ceil().max(0.0) as usize);
                let (lo, hi) =
                    blocks.get(i..j.min(blocks.len()))?.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), b| (lo.min(b.0), hi.max(b.1)));
                (lo <= hi).then(|| (g.cy - level(hi * zoom) * g.half, g.cy - level(lo * zoom) * g.half))
            })
            .collect();
        g.paint(painter, &ys, wave, false, false);
    }
}

fn level(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }
}

fn stroke_path(mesh: &mut Mesh, points: &[Pos2], stroke: Stroke, feather: f32) {
    if points.len() >= 2 && !stroke.is_empty() {
        let mut path = egui::epaint::tessellator::Path::default();
        path.add_open_points(points);
        path.stroke_open(feather, &stroke.into(), mesh);
    }
}

#[derive(Clone, Copy)]
enum Feather {
    Legacy,
    Off,
}

/// One column per physical pixel across the visible part of a channel's band, and two more on
/// each side within the band (see `Grid::new`), each summing up a one-point window of timeline
/// samples anchored to absolute positions, so scrolling doesn't change what a column shows.
struct Grid {
    vis: Rect,
    tl_x: f32,
    scroll: f64,
    /// Timeline samples per point, and per column.
    spp: f64,
    step: f64,
    px: f32,
    /// A one-point line, in whole physical pixels.
    weight: f32,
    cy: f32,
    half: f32,
    /// The first column's physical pixel and absolute window index, and the column count.
    p0: f32,
    k0: f64,
    cols: usize,
    timeline_columns: bool,
}

impl Grid {
    fn new(painter: &Painter, s: &Session, tl: Rect, band: Rect) -> Option<Grid> {
        Self::for_wave(painter, s, tl, band, None)
    }

    fn for_wave(painter: &Painter, s: &Session, tl: Rect, band: Rect, style: Option<WaveformStyle>) -> Option<Grid> {
        let vis = painter.clip_rect().intersect(band);
        if !vis.is_positive() {
            return None;
        }
        let ppp = painter.pixels_per_point();
        let px = 1.0 / ppp;
        let weight = ppp.round().max(1.0) * px * style.map_or(1.0, |options| options.thickness_scale);
        let spp = s.edit.zoom.samples_per_px.max(0.01);
        let step = spp * f64::from(px);
        let scroll = s.edit.zoom.scroll as f64;
        // The columns reach two pixels past what is painted, within the band, where a clip is
        // painted in parts. The calibrated renderer also needs a neighbouring peak for smoothing,
        // so the contour is identical on both sides of a selection boundary.
        let reach_pixels = if style.is_some() { 3.0 } else { 2.0 };
        let reach = vis.expand2(vec2(reach_pixels * px, 0.0)).intersect(band);
        let p0 = (reach.min.x * ppp).floor();
        let k0 = ((scroll + f64::from((p0 + 0.5) * px - tl.min.x) * spp) / step).floor();
        let cy = ((band.center().y - weight * 0.5) * ppp).round() * px + weight * 0.5;
        let cols = ((reach.max.x * ppp).ceil() - p0).max(0.0) as usize;
        Some(Grid {
            vis,
            tl_x: tl.min.x,
            scroll,
            spp,
            step,
            px,
            weight,
            cy,
            half: band.height() * 0.46,
            p0,
            k0,
            cols,
            timeline_columns: style.is_some(),
        })
    }

    fn pos_at(&self, x: f32) -> f64 {
        self.scroll + f64::from(x - self.tl_x) * self.spp
    }

    fn x_at(&self, pos: f64) -> f32 {
        self.tl_x + ((pos - self.scroll) / self.spp) as f32
    }

    /// How far each column's window reaches into its neighbours': a column is `step` apart but sums
    /// up a whole point.
    fn overlap(&self) -> f64 {
        (self.spp - self.step).max(0.0)
    }

    /// The timeline position where the first column's window starts.
    fn start(&self) -> f64 {
        self.k0 * self.step - self.overlap() * 0.5
    }

    fn peak_window(&self, style: Option<WaveformStyle>, power: bool) -> f64 {
        let ordinary = self.step + self.overlap();
        if let Some(style) = style.filter(|_| !power) { peak_smoothing::peak_window(self.step, ordinary, style.peak_window_pixels) } else { ordinary }
    }

    fn paint_wave(&self, painter: &Painter, ys: &[Span], outlines: bool, rectified: bool, color: Color32, paint: &mut WavePaint<'_>) {
        let Some(style) = paint.style.filter(|_| !outlines) else {
            paint.mesh(painter, self.legacy_mesh(ys, color, outlines, rectified));
            return;
        };
        let painter = painter.with_clip_rect(self.vis);
        if style.pixel_coverage {
            let segments = self.coverage_segments(ys);
            if style.gpu_coverage {
                #[cfg(all(feature = "waveform-gpu", not(target_arch = "wasm32")))]
                if gpu_coverage::paint(&painter, &segments, color, paint.mask.as_deref_mut()) {
                    return;
                }
            }
            paint.mesh(&painter, pixel_coverage::mesh(&segments, self.vis, 1.0 / self.px, color));
        } else {
            let mut mesh = Mesh::default();
            self.strip(&mut mesh, ys, color, Feather::Off);
            paint.mesh(&painter, mesh);
        }
    }

    fn coverage_segments(&self, spans: &[Span]) -> Vec<Segment> {
        let mut segments = Vec::with_capacity(spans.len() + 2);
        let mut previous = None;
        // The same centers, minimum thickness and half-column caps used by strip().
        for (column, span) in spans.iter().enumerate() {
            let Some(span) = span else {
                previous = None;
                continue;
            };
            let (top, bottom) = self.thick(*span);
            let edge = Edge { x: self.x(column) / self.px, top: top / self.px, bottom: bottom / self.px };
            let first = previous.unwrap_or(Edge { x: edge.x - 0.5, ..edge });
            segments.push(Segment { first, last: edge });
            if spans.get(column + 1).is_none_or(Option::is_none) {
                segments.push(Segment { first: edge, last: Edge { x: edge.x + 0.5, ..edge } });
            }
            previous = Some(edge);
        }
        segments
    }

    fn paint(&self, painter: &Painter, ys: &[Option<(f32, f32)>], wave: Color32, outlines: bool, rectified: bool) {
        painter.add(Shape::mesh(self.legacy_mesh(ys, wave, outlines, rectified)));
    }

    /// The original fill and outline for recording and A/B.
    fn legacy_mesh(&self, ys: &[Option<(f32, f32)>], wave: Color32, outlines: bool, rectified: bool) -> Mesh {
        let mut mesh = Mesh::default();
        self.strip(&mut mesh, ys, if outlines { wave.gamma_multiply(0.55) } else { wave }, Feather::Legacy);
        let edges: &[fn((f32, f32)) -> f32] = match (outlines, rectified) {
            (false, _) => &[],
            (true, true) => &[|y| y.0],
            (true, false) => &[|y| y.0, |y| y.1],
        };
        for edge in edges {
            self.strip(&mut mesh, &self.outline(ys, *edge), wave, Feather::Legacy);
        }
        mesh
    }

    fn x(&self, column: usize) -> f32 {
        if self.timeline_columns {
            // Place each peak at the actual center of its time window. A fractional-pixel pan
            // moves the same peak instead of swapping it abruptly into the next screen column.
            self.x_at((self.k0 + column as f64 + 0.5) * self.step)
        } else {
            (self.p0 + column as f32 + 0.5) * self.px
        }
    }

    /// Each column's outline span along one `edge`, reaching halfway to its neighbours' edges.
    fn outline(&self, ys: &[Option<(f32, f32)>], edge: fn((f32, f32)) -> f32) -> Vec<Option<(f32, f32)>> {
        ys.iter()
            .enumerate()
            .map(|(c, y)| {
                let y = edge((*y)?);
                let near = |i: Option<usize>| i.and_then(|i| ys.get(i).copied().flatten()).map_or(y, |n| (edge(n) + y) * 0.5);
                let (a, b) = (near(c.checked_sub(1)), near(Some(c + 1)));
                Some((y.min(a).min(b) - self.weight * 0.5, y.max(a).max(b) + self.weight * 0.5))
            })
            .collect()
    }

    fn thick(&self, (top, bottom): (f32, f32)) -> (f32, f32) {
        if bottom - top < self.weight { ((top + bottom - self.weight) * 0.5, (top + bottom + self.weight) * 0.5) } else { (top, bottom) }
    }

    /// Fill each column's (top, bottom) span, at least `weight` tall, joined to its neighbours in
    /// one triangle strip and anti-aliased at both ends. Runs of equal spans share vertices.
    fn strip(&self, mesh: &mut Mesh, spans: &[Option<(f32, f32)>], color: Color32, feather: Feather) {
        let half = self.px * 0.5;
        let feathered = !matches!(feather, Feather::Off);
        let push = |mesh: &mut Mesh, prev: &mut Option<u32>, x: f32, (top, bot): (f32, f32), edge: (f32, f32)| {
            let i = mesh.vertices.len() as u32;
            if feathered {
                let inner = (bot - top) * 0.5;
                mesh.colored_vertex(pos2(x, top - edge.0), Color32::TRANSPARENT);
                mesh.colored_vertex(pos2(x, top + edge.0.min(inner)), color);
                mesh.colored_vertex(pos2(x, bot - edge.1.min(inner)), color);
                mesh.colored_vertex(pos2(x, bot + edge.1), Color32::TRANSPARENT);
            } else {
                mesh.colored_vertex(pos2(x, top), color);
                mesh.colored_vertex(pos2(x, bot), color);
            }
            if let Some(j) = *prev {
                for k in 0..if feathered { 3 } else { 1 } {
                    mesh.add_triangle(j + k, j + k + 1, i + k);
                    mesh.add_triangle(j + k + 1, i + k + 1, i + k);
                }
            }
            *prev = Some(i);
        };
        let at = |c: Option<usize>| c.and_then(|c| spans.get(c).copied().flatten()).map(|span| self.thick(span));
        let mut prev = None;
        for c in 0..spans.len() {
            let Some(span) = at(Some(c)) else {
                prev = None;
                continue;
            };
            let x = self.x(c);
            let (before, after) = (at(c.checked_sub(1)), at(Some(c + 1)));
            let edge = match feather {
                Feather::Legacy => (half, half),
                Feather::Off => (0.0, 0.0),
            };
            if before.is_none() {
                push(mesh, &mut prev, x - half, span, edge);
            }
            if before != Some(span) || after != Some(span) {
                push(mesh, &mut prev, x, span, edge);
            }
            if after.is_none() {
                push(mesh, &mut prev, x + half, span, edge);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Grid, Runs};
    use egui::{Painter, Rect, pos2};
    use soundcraft_mix::OVERVIEW_FRAMES;

    #[test]
    fn envelope_columns_follow_fractional_pixel_scroll() {
        let mut s = soundcraft_model::Session::default();
        s.edit.zoom.samples_per_px = 32.0;
        let ctx = egui::Context::default();
        let tl = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 50.0));
        let painter = Painter::new(ctx, egui::LayerId::background(), tl);
        let style =
            super::WaveformStyle { smooth_envelope: true, peak_window_pixels: 4.0, pixel_coverage: false, gpu_coverage: false, thickness_scale: 1.0 };
        let before = Grid::for_wave(&painter, &s, tl, tl, Some(style)).unwrap();
        s.edit.zoom.scroll += 8;
        let after = Grid::for_wave(&painter, &s, tl, tl, Some(style)).unwrap();
        let after_column = (before.k0 + 10.0 - after.k0) as usize;
        assert!(after.x(after_column) < before.x(10));
        assert!(before.x(10) - after.x(after_column) < before.px);
    }

    #[test]
    fn thickness_adjusts_flat_segments_without_expanding_existing_peaks() {
        let session = soundcraft_model::Session::default();
        let ctx = egui::Context::default();
        let tl = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 50.0));
        let painter = Painter::new(ctx, egui::LayerId::background(), tl);
        let style =
            super::WaveformStyle { thickness_scale: 2.0, smooth_envelope: false, peak_window_pixels: 2.0, pixel_coverage: true, gpu_coverage: false };
        let original = Grid::for_wave(&painter, &session, tl, tl, None).unwrap();
        let thicker = Grid::for_wave(&painter, &session, tl, tl, Some(style)).unwrap();
        let height = |(top, bottom)| bottom - top;
        assert!(height(thicker.thick((20.0, 20.0))) > height(original.thick((20.0, 20.0))));
        assert_eq!(thicker.thick((10.0, 30.0)), original.thick((10.0, 30.0)));
    }

    /// A clip a selection covers in part is painted in parts, each through its own clip rect. Each
    /// part's columns reach past it, so an outline at the part's edge is shaped by its
    /// true neighbour, as when the clip is painted whole; they never reach past the clip itself.
    #[test]
    fn a_part_of_a_waveform_sees_the_columns_beside_it() {
        let s = soundcraft_model::Session::default();
        let ctx = egui::Context::default();
        let (tl, band) = (Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 50.0)), Rect::from_min_max(pos2(100.0, 0.0), pos2(300.0, 50.0)));
        let span = |clip: Rect| {
            let g = Grid::new(&Painter::new(ctx.clone(), egui::LayerId::background(), clip), &s, tl, band).unwrap();
            (g.p0 * g.px, (g.p0 + g.cols as f32) * g.px)
        };
        let (from, to) = span(Rect::from_min_max(pos2(150.0, 0.0), pos2(200.0, 50.0)));
        assert!(from < 150.0 && to > 200.0, "the part's columns span {from}..{to}, not past 150..200");
        let (from, to) = span(Rect::from_min_max(pos2(50.0, 0.0), pos2(350.0, 50.0)));
        assert!(from >= 100.0 && to <= 300.0, "the columns span {from}..{to}, past the clip at 100..300");
    }

    /// The outline a part paints up to its edge, out to the column past it that the strip joins
    /// it to, is the outline the whole clip paints there.
    #[test]
    fn a_part_of_an_outlined_waveform_keeps_the_whole_outline_at_its_edge() {
        let s = soundcraft_model::Session::default();
        let ctx = egui::Context::default();
        let (tl, band) = (Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 50.0)), Rect::from_min_max(pos2(100.0, 0.0), pos2(300.0, 50.0)));
        let grid = |clip: Rect| Grid::new(&Painter::new(ctx.clone(), egui::LayerId::background(), clip), &s, tl, band).unwrap();
        // A peak in the part, the same at each absolute column whichever grid draws it: on each
        // side the outline's top is set by the neighbour outward, the one a short reach loses.
        let tops = |g: &Grid| -> Vec<Option<(f32, f32)>> {
            (0..g.cols).map(|c| Some(((30.0 - (g.k0 + c as f64 - 175.0).abs() * 0.2) as f32, 45.0))).collect()
        };
        let (whole, part) = (grid(band), grid(Rect::from_min_max(pos2(150.0, 0.0), pos2(200.0, 50.0))));
        let (whole_line, part_line) = (whole.outline(&tops(&whole), |y| y.0), part.outline(&tops(&part), |y| y.0));
        let shift = (part.k0 - whole.k0) as usize;
        let mut checked = 0;
        for (c, span) in part_line.iter().enumerate() {
            let x = (part.p0 + c as f32 + 0.5) * part.px;
            if x < part.vis.min.x - part.px || x > part.vis.max.x + part.px {
                continue;
            }
            assert_eq!(*span, whole_line[c + shift], "the outline at x {x} differs from the whole clip's");
            checked += 1;
        }
        assert!(checked > 2, "only {checked} columns were compared");
    }

    #[test]
    fn a_short_last_run_weighs_by_its_frames_in_the_power_view() {
        let len = OVERVIEW_FRAMES as u64;
        let mean = |power: &[f32], first, frames| Runs { ranges: &[], power, len: OVERVIEW_FRAMES, frames }.mean_power(first, usize::MAX);
        // A silent run, then a last run of one full-scale frame.
        let short = mean(&[0.0, 1.0], 0, len + 1).unwrap();
        let full = mean(&[0.0, 1.0], 0, 2 * len).unwrap();
        assert!(short < full / 10.0, "{short} against {full}");
        assert!(mean(&[0.0; 5], 4, len).is_none(), "runs past the end weigh nothing");
    }
}
