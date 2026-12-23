//! Clip waveforms, drawn per physical pixel, or as a line through the samples at the sample level.

use egui::{Color32, Mesh, Painter, Rect, Shape, Stroke, pos2, vec2};
use soundcraft_model::{Clip, Session, SourceAudio};
use soundcraft_time::Samples;

/// Where to draw: the painter, the session and the timeline rect that maps samples to x.
#[derive(Clone, Copy)]
pub struct Canvas<'a> {
    pub painter: &'a Painter,
    pub s: &'a Session,
    pub tl: Rect,
}

/// Draw a clip's audio across `body`, one band per channel, `channels` of them at most.
pub fn draw(canvas: Canvas<'_>, clip: &Clip, audio: &SourceAudio, channels: usize, body: Rect, wave: Color32) {
    if let Some(st) = soundcraft_mix::streamed(audio) {
        overview(canvas, clip, (st.overview(), st.power(), st.frames()), channels, body, wave);
        return;
    }
    for (ch, band) in bands(body, channels.min(audio.peaks.len()).max(1)).enumerate() {
        channel(canvas, clip, audio, ch, band, wave);
    }
}

/// How many channel bands [`draw`] splits `audio` into.
pub fn lanes(audio: &SourceAudio) -> usize {
    soundcraft_mix::streamed(audio).map_or(audio.peaks.len(), |st| st.channels())
}

/// The mean power of the overview runs from run `first` on, each weighted by its frames: every
/// run holds [`soundcraft_mix::OVERVIEW_FRAMES`] frames except the last of a file of `frames`.
fn mean_power(runs: &[f32], first: usize, frames: u64) -> Option<f32> {
    let len = soundcraft_mix::OVERVIEW_FRAMES as u64;
    let (sum, weight) = runs.iter().enumerate().fold((0.0, 0.0), |(sum, weight), (k, &m)| {
        let w = frames.saturating_sub((first + k) as u64 * len).min(len) as f64;
        (sum + f64::from(m) * w, weight + w)
    });
    (weight > 0.0).then(|| (sum / weight) as f32)
}

/// Where a clip's audio lies on the timeline, as the mix engine plays it.
#[derive(Clone, Copy)]
struct Placed {
    /// The timeline position of the audio's first sample.
    origin: f64,
    /// Timeline samples per sample of the audio.
    stretch: f64,
}

impl Placed {
    fn of(clip: &Clip) -> Self {
        let stretch = if clip.stretch.is_finite() && clip.stretch > 0.0 { clip.stretch } else { 1.0 };
        Placed { origin: clip.start as f64 - clip.source_offset() as f64 * stretch, stretch }
    }

    /// The timeline position of the audio's sample `at`.
    fn timeline(self, at: f64) -> f64 {
        self.origin + at * self.stretch
    }

    /// The sample of the audio at timeline position `pos`.
    fn sample(self, pos: f64) -> f64 {
        (pos - self.origin) / self.stretch
    }

    /// How many samples of the audio play in `len` timeline samples.
    fn samples(self, len: f64) -> f64 {
        len / self.stretch
    }
}

type Overview<'a> = (&'a [Vec<(f32, f32)>], &'a [Vec<f32>], u64);

fn overview(canvas: Canvas<'_>, clip: &Clip, (blocks, power, frames): Overview<'_>, channels: usize, body: Rect, wave: Color32) {
    let Canvas { painter, s, tl } = canvas;
    let (rectified, outlines) = (s.edit.flag("waveform.rectified"), s.edit.flag("waveform.outlines"));
    let show_power = s.edit.flag("waveform.power");
    let placed = Placed::of(clip);
    let len = soundcraft_mix::OVERVIEW_FRAMES as f64;
    let gain = |pos: f64| clip.gain_at((pos as Samples).saturating_sub(clip.start).min(clip.length).max(0)) * s.edit.zoom.waveform_zoom;
    for ((blocks, power), band) in blocks.iter().zip(power).zip(bands(body, channels.min(blocks.len()).max(1))) {
        let Some(g) = Grid::new(painter, s, tl, band) else { continue };
        let base = g.cy + g.half;
        let (start, step, overlap) = (placed.sample(g.start()), placed.samples(g.step), placed.samples(g.overlap()));
        let ys: Vec<Option<(f32, f32)>> = (0..g.cols)
            .map(|c| {
                let a = start + c as f64 * step;
                let (i, j) = ((a / len).floor().max(0.0) as usize, ((a + step + overlap) / len).ceil().max(0.0) as usize);
                let (lo, hi) = if show_power {
                    // The RMS of the runs under the column, as the in-memory power view draws it.
                    let rms = mean_power(power.get(i..j.min(power.len()))?, i, frames)?.sqrt();
                    (-rms, rms)
                } else {
                    blocks.get(i..j.min(blocks.len()))?.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), b| (lo.min(b.0), hi.max(b.1)))
                };
                if lo > hi {
                    return None;
                }
                let k = gain((g.k0 + c as f64 + 0.5) * g.step);
                Some(if rectified {
                    (base - level(lo.abs().max(hi.abs()) * k) * g.half * 2.0, base)
                } else {
                    (g.cy - level(hi * k) * g.half, g.cy - level(lo * k) * g.half)
                })
            })
            .collect();
        g.paint(painter, &ys, wave, outlines, rectified);
    }
}

fn bands(body: Rect, n: usize) -> impl Iterator<Item = Rect> {
    let h = body.height() / n as f32;
    (0..n).map(move |k| Rect::from_min_size(pos2(body.min.x, body.min.y + h * k as f32), vec2(body.width(), h)))
}

fn channel(canvas: Canvas<'_>, clip: &Clip, audio: &SourceAudio, ch: usize, band: Rect, wave: Color32) {
    let Canvas { painter, s, tl } = canvas;
    let (Some(samples), Some(peaks)) = (audio.channel(ch), audio.peaks.get(ch)) else { return };
    let Some(g) = Grid::new(painter, s, tl, band) else { return };
    let (rectified, power, outlines) = (s.edit.flag("waveform.rectified"), s.edit.flag("waveform.power"), s.edit.flag("waveform.outlines"));
    let placed = Placed::of(clip);
    let gain = |pos: f64| clip.gain_at((pos as Samples).saturating_sub(clip.start).min(clip.length).max(0)) * s.edit.zoom.waveform_zoom;
    let (start, step, overlap) = (placed.sample(g.start()), placed.samples(g.step), placed.samples(g.overlap()));
    if step <= 1.0 {
        let first = placed.sample(g.pos_at(g.vis.min.x)).floor().max(0.0) as usize;
        let last = placed.sample(g.pos_at(g.vis.max.x)).ceil() as usize;
        let from = first.saturating_sub(1);
        let points = samples.get(from..samples.len().min(last.saturating_add(2))).unwrap_or_default().iter().zip(from..).map(|(&v, i)| {
            let pos = placed.timeline(i as f64);
            pos2(g.x_at(pos), g.cy - level(v * gain(pos)) * g.half)
        });
        painter.add(Shape::line(points.collect(), Stroke::new(g.weight, wave)));
        return;
    }
    let spans = if power {
        peaks.rms_spans(samples, start, step, overlap, g.cols).into_iter().map(|r| r.map(|r| (-r, r))).collect()
    } else {
        peaks.spans(samples, start, step, overlap, g.cols)
    };
    let base = g.cy + g.half;
    let ys: Vec<Option<(f32, f32)>> = spans
        .into_iter()
        .enumerate()
        .map(|(c, span)| {
            let (lo, hi) = span?;
            let k = gain((g.k0 + c as f64 + 0.5) * g.step);
            Some(if rectified {
                (base - level(lo.abs().max(hi.abs()) * k) * g.half * 2.0, base)
            } else {
                (g.cy - level(hi * k) * g.half, g.cy - level(lo * k) * g.half)
            })
        })
        .collect();
    g.paint(painter, &ys, wave, outlines, rectified);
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
}

impl Grid {
    fn new(painter: &Painter, s: &Session, tl: Rect, band: Rect) -> Option<Grid> {
        let vis = painter.clip_rect().intersect(band);
        if !vis.is_positive() {
            return None;
        }
        let ppp = painter.pixels_per_point();
        let px = 1.0 / ppp;
        let weight = ppp.round().max(1.0) * px;
        let spp = s.edit.zoom.samples_per_px.max(0.01);
        let step = spp * f64::from(px);
        let scroll = s.edit.zoom.scroll as f64;
        // The columns reach two pixels past what is painted, within the band, where a clip is
        // painted in parts: the outline between the edge column and the one past it is shaped by
        // that one's own neighbour too, so both keep their true neighbours.
        let reach = vis.expand2(vec2(2.0 * px, 0.0)).intersect(band);
        let p0 = (reach.min.x * ppp).floor();
        let k0 = ((scroll + f64::from((p0 + 0.5) * px - tl.min.x) * spp) / step).floor();
        let cy = ((band.center().y - weight * 0.5) * ppp).round() * px + weight * 0.5;
        let cols = ((reach.max.x * ppp).ceil() - p0).max(0.0) as usize;
        Some(Grid { vis, tl_x: tl.min.x, scroll, spp, step, px, weight, cy, half: band.height() * 0.46, p0, k0, cols })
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

    /// Fill the columns' (top, bottom) spans; with `outlines`, edge them in `wave` around a lighter
    /// fill, along the top only when `rectified`.
    fn paint(&self, painter: &Painter, ys: &[Option<(f32, f32)>], wave: Color32, outlines: bool, rectified: bool) {
        let mut mesh = Mesh::default();
        self.strip(&mut mesh, ys, if outlines { wave.gamma_multiply(0.55) } else { wave });
        let edges: &[fn((f32, f32)) -> f32] = match (outlines, rectified) {
            (false, _) => &[],
            (true, true) => &[|y| y.0],
            (true, false) => &[|y| y.0, |y| y.1],
        };
        for edge in edges {
            self.strip(&mut mesh, &self.outline(ys, *edge), wave);
        }
        painter.add(Shape::mesh(mesh));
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

    /// Fill each column's (top, bottom) span, at least `weight` tall, joined to its neighbours in
    /// one triangle strip and anti-aliased at both ends. Runs of equal spans share vertices.
    fn strip(&self, mesh: &mut Mesh, spans: &[Option<(f32, f32)>], color: Color32) {
        let half = self.px * 0.5;
        let thick = |(top, bot): (f32, f32)| {
            if bot - top < self.weight { ((top + bot - self.weight) * 0.5, (top + bot + self.weight) * 0.5) } else { (top, bot) }
        };
        let push = |mesh: &mut Mesh, prev: &mut Option<u32>, x: f32, (top, bot): (f32, f32)| {
            let i = mesh.vertices.len() as u32;
            mesh.colored_vertex(pos2(x, top - half), Color32::TRANSPARENT);
            mesh.colored_vertex(pos2(x, top + half), color);
            mesh.colored_vertex(pos2(x, bot - half), color);
            mesh.colored_vertex(pos2(x, bot + half), Color32::TRANSPARENT);
            if let Some(j) = *prev {
                for k in 0..3 {
                    mesh.add_triangle(j + k, j + k + 1, i + k);
                    mesh.add_triangle(j + k + 1, i + k + 1, i + k);
                }
            }
            *prev = Some(i);
        };
        let at = |c: Option<usize>| c.and_then(|c| spans.get(c).copied().flatten()).map(thick);
        let mut prev = None;
        for c in 0..spans.len() {
            let Some(span) = at(Some(c)) else {
                prev = None;
                continue;
            };
            let x = (self.p0 + c as f32 + 0.5) * self.px;
            let (before, after) = (at(c.checked_sub(1)), at(Some(c + 1)));
            if before.is_none() {
                push(mesh, &mut prev, x - half, span);
            }
            if before != Some(span) || after != Some(span) {
                push(mesh, &mut prev, x, span);
            }
            if after.is_none() {
                push(mesh, &mut prev, x + half, span);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Canvas, Grid, draw, mean_power};
    use craft_audio::{AudioBuffer, EncodeFormat, EncodeOptions};
    use egui::{Color32, Painter, Rect, Shape, pos2};
    use soundcraft_mix::OVERVIEW_FRAMES;
    use soundcraft_model::{Clip, ClipId, SourceAudio, SourceId};

    /// The leftmost and rightmost x where the waveform of `clip` is drawn loud.
    fn loud(clip: &Clip, audio: &SourceAudio, spp: f64, scroll: i64) -> (f32, f32) {
        let mut s = soundcraft_model::Session::default();
        (s.edit.zoom.samples_per_px, s.edit.zoom.scroll) = (spp, scroll);
        let (ctx, layer) = (egui::Context::default(), egui::LayerId::background());
        let tl = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 100.0));
        let painter = Painter::new(ctx.clone(), layer, tl);
        draw(Canvas { painter: &painter, s: &s, tl }, clip, audio, 1, tl, Color32::WHITE);
        let points: Vec<_> = ctx.graphics(|g| {
            let shapes = g.get(layer).into_iter().flat_map(|list| list.all_entries());
            shapes
                .flat_map(|shape| match &shape.shape {
                    Shape::Mesh(mesh) => mesh.vertices.iter().map(|v| v.pos).collect(),
                    Shape::Path(path) => path.points.clone(),
                    _ => Vec::new(),
                })
                .collect()
        });
        let loud = || points.iter().filter(|p| (p.y - tl.center().y).abs() > tl.height() * 0.3).map(|p| p.x);
        (loud().fold(f32::INFINITY, f32::min), loud().fold(f32::NEG_INFINITY, f32::max))
    }

    /// What is heard at a position of a stretched clip is drawn there: from the samples, from a file
    /// played from disk, and as a line at the sample level.
    #[test]
    fn a_stretched_clip_shows_its_audio_where_it_plays() {
        let samples: Vec<f32> = (0..100_000).map(|i| if (80_000..90_000).contains(&i) { 0.9 } else { 0.0 }).collect();
        let buffer = AudioBuffer { sample_rate: 48_000, channels: vec![samples] };
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("late.wav");
        std::fs::write(&file, craft_audio::encode(&buffer, &EncodeOptions::new(EncodeFormat::Wav)).unwrap()).unwrap();
        let streamed = soundcraft_mix::open_streamed(&file, 48_000, 0).unwrap().unwrap();
        assert!(soundcraft_mix::streamed(&streamed).is_some());
        let whole = SourceAudio::new(buffer);
        for stretch in [1.0, 1.5, 0.5] {
            let (start, offset) = (5_000, 20_000);
            let mut clip = Clip::audio(ClipId(1), "late", SourceId(1), offset, start, (80_000.0 * stretch) as i64);
            clip.stretch = stretch;
            let plays = |sample: i64| start as f64 + (sample - offset) as f64 * stretch;
            for audio in [&whole, &*streamed] {
                let (from, to) = loud(&clip, audio, 500.0, 0);
                let (left, right) = ((plays(80_000) / 500.0) as f32, (plays(90_000) / 500.0) as f32);
                assert!((from - left).abs() < 3.0 && (to - right).abs() < 3.0, "at {stretch} it is drawn from {from} to {to}, not {left} to {right}");
            }
            let (from, _) = loud(&clip, &whole, 0.5, plays(80_000) as i64 - 100);
            assert!((from - 200.0).abs() < 5.0, "at {stretch} the line gets loud at {from}, not at 200");
        }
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
        // A silent run, then a last run of one full-scale frame.
        let short = mean_power(&[0.0, 1.0], 0, len + 1).unwrap();
        let full = mean_power(&[0.0, 1.0], 0, 2 * len).unwrap();
        assert!(short < full / 10.0, "{short} against {full}");
        assert!(mean_power(&[0.0], 4, len).is_none(), "runs past the end weigh nothing");
    }
}
