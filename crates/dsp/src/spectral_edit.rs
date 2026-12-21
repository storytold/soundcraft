//! Short-time Fourier analysis and band gain for the clip editor.
//! Periodic Hann windows with a half-window hop sum to one. The inverse uses
//! the same grid as the display, with zero padding beyond the clip boundaries.
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::sync::Arc;

pub const SIZE: usize = 2048;
pub mod beats;
pub mod profile;
pub mod stems;
const HOP: usize = SIZE / 2;

pub struct Analysis {
    forward: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    bins: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl Default for Analysis {
    fn default() -> Self {
        let forward = FftPlanner::new().plan_fft_forward(SIZE);
        let window = (0..SIZE).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / SIZE as f32).cos()).collect();
        Self { scratch: vec![Complex32::default(); forward.get_inplace_scratch_len()], forward, window, bins: vec![Complex32::default(); SIZE] }
    }
}

impl Analysis {
    fn frame(&mut self, input: &[f32], center: usize) {
        for (i, (x, w)) in self.bins.iter_mut().zip(&self.window).enumerate() {
            let v = center.checked_add(i).and_then(|n| n.checked_sub(HOP)).and_then(|n| input.get(n)).copied().unwrap_or_default();
            *x = Complex32::new(if v.is_finite() { v * w } else { 0.0 }, 0.0);
        }
        self.forward.process_with_scratch(&mut self.bins, &mut self.scratch);
    }

    /// Maximum channel amplitude per positive-frequency bin. Opposite polarity
    /// stereo channels must remain visible even if their mono sum is silent.
    pub fn magnitudes(&mut self, audio: &[Vec<f32>], center: usize) -> [f32; HOP + 1] {
        let mut peaks = [0.0_f32; HOP + 1];
        for ch in audio {
            self.frame(ch, center);
            for (p, b) in peaks.iter_mut().zip(&self.bins) {
                *p = p.max(b.norm() * (4.0 / SIZE as f32));
            }
        }
        peaks[0] *= 0.5;
        peaks[HOP] *= 0.5;
        peaks
    }
}

/// Clip-relative sample offsets and frequencies in Hz. Lasso edges are
/// straight in the editor's square-root frequency scale.
pub enum Shape {
    Band(f32, f32),
    Union(Vec<Shape>),
    Lasso(Vec<(usize, f32)>),
    Brush { points: Vec<(usize, f32)>, samples: usize, hz: f32 },
}

impl Shape {
    /// A flat lasso adds no frequencies, but must not invalidate the other
    /// gestures in a union. This check also works without any audio context.
    pub fn has_frequency_extent(&self) -> bool {
        match self {
            Self::Union(parts) => parts.iter().any(Self::has_frequency_extent),
            Self::Lasso(points) => points.first().is_some_and(|first| points.iter().any(|pt| pt.1 != first.1)),
            Self::Band(lo, hi) => lo < hi,
            Self::Brush { points, hz, .. } => !points.is_empty() && *hz > 0.,
        }
    }

    fn write_intervals<'a>(&'a self, out: &mut Vec<(&'a Shape, usize, usize)>) {
        match self {
            Self::Union(parts) => {
                for part in parts {
                    part.write_intervals(out);
                }
            }
            Self::Band(..) => out.push((self, 0, usize::MAX)),
            Self::Lasso(points) => {
                if !self.has_frequency_extent() {
                    return;
                }
                // Give each probe only the samples between its own cuts.
                // Bins shared by touching intervals are joined at synthesis.
                let vertices = corners(points);
                let mut cuts: Vec<_> = vertices.iter().map(|p| p.0).collect();
                for sample in crossing_samples(&vertices) {
                    // A second frequency band may survive this crossing. Give the
                    // crossing its own exact slice, then rejoin only the bins present there.
                    cuts.extend([sample, sample.saturating_add(1)]);
                }
                cuts.sort_unstable();
                cuts.dedup();
                for pair in cuts.windows(2) {
                    let (l, r) = (pair[0], pair[1]);
                    if r - l > 1 || !self.spans(l).is_empty() {
                        out.push((self, l, r));
                    }
                }
            }
            Self::Brush { points, samples, .. } => {
                if let (Some(lo), Some(hi)) = (points.iter().map(|p| p.0).min(), points.iter().map(|p| p.0).max()) {
                    out.push((self, lo.saturating_sub(*samples), hi.saturating_add(*samples)));
                }
            }
        }
    }

    // When a narrow gesture falls between analysis centers, take its own
    // midpoint in both overlapping windows. Treat each stored polygon independently.
    fn analysis_spans(&self, center: usize, first: usize, last: usize, start: usize, end: usize) -> Vec<(f32, f32)> {
        let center_sample = center;
        let stop = if matches!(self, Shape::Lasso(_)) {
            if first >= end {
                return Vec::new();
            }
            last.min(end - 1)
        } else {
            last
        };
        let at = if matches!(self, Shape::Lasso(_)) && end - start <= HOP && !(start..end).contains(&center_sample) {
            (start + (end - start) / 2).clamp(first, stop)
        } else {
            center_sample.clamp(first, stop)
        };
        let mut bands = if matches!(self, Shape::Lasso(_)) { self.spans(at) } else { self.window_spans(at) };
        if let Shape::Lasso(points) = self {
            // A second lobe can begin and end between adjacent FFT centers.
            let mut cuts = Vec::new();
            if bands.is_empty() {
                cuts.extend(corners(points).into_iter().map(|p| p.0).filter(|x| *x > first && *x <= stop));
            }
            cuts.extend([first, stop.saturating_add(1)]);
            cuts.sort_unstable();
            cuts.dedup();
            for pair in cuts.windows(2) {
                let x = pair[0] + (pair[1] - pair[0]) / 2;
                if x != at {
                    bands.extend(self.spans(x));
                }
                if bands.is_empty() || pair[1] - pair[0] <= 2 {
                    for p in [pair[0], pair[1] - 1] {
                        if p != at && p != x {
                            bands.extend(self.spans(p));
                        }
                    }
                }
            }
        }
        bands.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        bands.dedup();
        bands
    }
    fn window_spans(&self, at: usize) -> Vec<(f32, f32)> {
        let points = match self {
            Self::Union(v) => return v.iter().flat_map(|x| x.window_spans(at)).collect(),
            Self::Band(..) => return self.spans(at),
            Self::Lasso(p) | Self::Brush { points: p, .. } => p,
        };
        let spans = self.spans(at);
        if !spans.is_empty() || points.is_empty() {
            return spans;
        }
        let (lo, hi) = points.iter().fold((usize::MAX, 0), |(l, h), p| (l.min(p.0), h.max(p.0)));
        if hi - lo < HOP && at.abs_diff(lo + (hi - lo) / 2) < HOP {
            return self.spans(lo + (hi - lo) / 2);
        }
        spans
    }

    /// Disjoint vertical spans at a sample, shared by preview and processing.
    pub fn spans(&self, x: usize) -> Vec<(f32, f32)> {
        self.column_spans(x, x)
    }

    /// Sweep a brush over the inclusive display column. Other shapes are
    /// sampled at its left edge. A single-sample column is an exact slice.
    pub fn column_spans(&self, x: usize, right: usize) -> Vec<(f32, f32)> {
        let mut spans = Vec::new();
        match self {
            Self::Union(areas) => {
                let mut bands: Vec<_> = areas.iter().flat_map(|area| area.column_spans(x, right)).collect();
                bands.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                let mut merged: Vec<(f32, f32)> = Vec::new();
                for (lo, hi) in bands {
                    if let Some(last) = merged.last_mut()
                        && lo <= last.1
                    {
                        last.1 = last.1.max(hi);
                    } else {
                        merged.push((lo, hi));
                    }
                }
                return merged;
            }
            Self::Band(lo, hi) => spans.push((*lo, *hi)),
            Self::Lasso(points) => {
                let mut hits = Vec::new();
                for (&a, &b) in points.iter().zip(points.iter().cycle().skip(1)) {
                    if (a.0 <= x) != (b.0 <= x) {
                        hits.push(edge(a, b, x));
                    }
                }
                hits.sort_unstable_by(f32::total_cmp);
                for pair in hits.as_chunks::<2>().0 {
                    if pair[0] < pair[1] {
                        spans.push((pair[0], pair[1]));
                    }
                }
            }
            Self::Brush { points, samples, hz } => {
                // Sweep a rectangular tip along each segment, including a single dab.
                for (&a, &b) in points.iter().zip(points.iter().skip(1).chain(points.last())) {
                    let lo = x.saturating_sub(*samples).max(a.0.min(b.0));
                    let hi = right.saturating_add(*samples).min(a.0.max(b.0));
                    if lo > hi {
                        continue;
                    }
                    let (u, v) = if a.0 == b.0 { (a.1, b.1) } else { (edge(a, b, lo), edge(a, b, hi)) };
                    spans.push(((u.min(v) - hz).max(0.0), u.max(v) + hz));
                }
                spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                spans.dedup_by(|next, last| {
                    if next.0 > last.1 {
                        return false;
                    }
                    last.1 = last.1.max(next.1);
                    true
                });
            }
        }
        spans
    }
}

// Do not split a straight line at every mouse sample. Preserve corners
// and reversals in the same square-root coordinates used by the editor.
fn corners(points: &[(usize, f32)]) -> Vec<(usize, f32)> {
    let n = points.len();
    let mut out = Vec::new();
    for (i, &b) in points.iter().enumerate() {
        let a = points[(i + n - 1) % n];
        let c = points[(i + 1) % n];
        if (a.0 < b.0 && b.0 < c.0 || c.0 < b.0 && b.0 < a.0)
            && (b.0 as f64 - a.0 as f64) * f64::from(c.1.sqrt() - b.1.sqrt()) == (c.0 as f64 - b.0 as f64) * f64::from(b.1.sqrt() - a.1.sqrt())
        {
            continue;
        }
        out.push(b);
    }
    out
}

// A self-intersection can pinch the entire slice to zero between
// vertices. Locate candidates geometrically, then check the actual
// even-odd polygon before splitting the write envelope.
fn crossing_samples(vertices: &[(usize, f32)]) -> Vec<usize> {
    let edges: Vec<_> = vertices
        .iter()
        .zip(vertices.iter().cycle().skip(1))
        .filter_map(|(&a, &b)| {
            if a.0 == b.0 {
                return None;
            }
            let (a, b) = if a.0 < b.0 { (a, b) } else { (b, a) };
            let slope = f64::from(b.1.sqrt() - a.1.sqrt()) / (b.0 - a.0) as f64;
            Some((a, b, slope))
        })
        .collect();
    let mut cuts = Vec::new();
    for (i, &(a, b, m)) in edges.iter().enumerate() {
        for &(c, d, k) in &edges[..i] {
            let from = a.0.max(c.0);
            let until = b.0.min(d.0);
            if from >= until || m == k {
                continue;
            }
            let left = f64::from(a.1.sqrt()) + m * (from - a.0) as f64;
            let right = f64::from(c.1.sqrt()) + k * (from - c.0) as f64;
            let offset = (right - left) / (m - k);
            if !(0.0..(until - from) as f64).contains(&offset) {
                continue;
            }
            let x = from.saturating_add(offset.round() as usize);
            if x < until && edge(a, b, x) == edge(c, d, x) {
                cuts.push(x);
            }
        }
    }
    cuts.sort_unstable();
    cuts.dedup();
    cuts
}

fn edge(a: (usize, f32), b: (usize, f32), x: usize) -> f32 {
    if a.1 == b.1 {
        return a.1;
    }
    let t = (x as f64 - a.0 as f64) / (b.0 as f64 - a.0 as f64);
    (a.1.sqrt() + (b.1.sqrt() - a.1.sqrt()) * t as f32).powi(2)
}

#[derive(Clone, Copy)]
pub enum Change {
    Gain(f32),
    Repair(f32),
}

struct Reference {
    bins: Vec<Complex32>,
    center: usize,
}

impl Reference {
    fn new(analysis: &mut Analysis, input: &[f32], center: usize) -> Self {
        analysis.frame(input, center);
        Self { bins: analysis.bins.clone(), center }
    }

    fn predict(&self, k: usize, at: usize) -> Complex32 {
        // Advance the Hann side lobes with their peak to preserve phase coherence.
        let mut peak = k;
        for i in k.saturating_sub(1)..=(k + 1).min(SIZE - 1) {
            if k != 0 && k != HOP && self.bins[i].norm_sqr() > self.bins[peak].norm_sqr() {
                peak = i;
            }
        }
        let phase = std::f32::consts::TAU * (((at + SIZE - self.center % SIZE) % SIZE * peak) % SIZE) as f32 / SIZE as f32;
        self.bins[k] * Complex32::from_polar(1.0, phase)
    }
}

/// Interpolate the surrounding spectral envelope, retaining local phase.
/// A missing partial uses the phase of the nearer reference advanced to this frame.
fn replacement(refs: &[Reference], k: usize, at: usize, old: Complex32) -> Complex32 {
    let left = &refs[0];
    let mut near = left;
    let mut level = left.bins[k].norm();
    if let Some(right) = refs.get(1) {
        let t = at.saturating_sub(left.center) as f32 / (right.center - left.center) as f32;
        level += (right.bins[k].norm() - level) * t;
        if t > 0.5 {
            near = right;
        }
    }
    let mag = old.norm();
    if mag > (level * 1e-4).max(1e-6) {
        old * (level / mag)
    } else {
        let phase = near.predict(k, at);
        let seed = if phase.norm() > 1e-12 {
            phase
        } else {
            refs.iter().map(|r| r.predict(k, at)).max_by(|a, b| a.norm().total_cmp(&b.norm())).unwrap_or_default()
        };
        seed * (level / seed.norm().max(1e-12))
    }
}

// Evaluate the swept rectangular tip over a segment, rather than snapping
// the stroke to discrete centres. At integer x the interval [x - r, x + r]
// can include a frequency crossed entirely between two adjacent centres.
fn brush_support(points: &[(usize, f32)], samples: usize, hz: f32, f: f32, bin: f32) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let below = |v: f32| f - (v + hz) >= bin;
    let above = |v: f32| (v - hz).max(0.) - f >= bin;
    for (&a, &b) in points.iter().zip(points.iter().skip(1).chain(points.last())) {
        let (a, b) = if a.0 <= b.0 { (a, b) } else { (b, a) };
        if above(a.1.min(b.1)) || below(a.1.max(b.1)) {
            continue;
        }
        let from = a.0.saturating_sub(samples);
        let to = b.0.saturating_add(samples);
        if a.0 == b.0 || a.1 == b.1 {
            ranges.push((from, to));
            continue;
        }
        // On this monotone segment the leading edge enters the bin before
        // the trailing edge leaves it. Search the expanded sample domain
        // with exactly the same endpoint interpolation as column_spans.
        let rising = b.1 > a.1;
        let search = |entering: bool| {
            let (mut lo, mut hi) = (from, to.saturating_add(1));
            while lo < hi {
                let x = lo + (hi - lo) / 2;
                let tip = if entering { x.saturating_add(samples).min(b.0) } else { x.saturating_sub(samples).max(a.0) };
                let v = edge(a, b, tip);
                let before = if rising == entering { below(v) } else { above(v) };
                if before == entering {
                    lo = x + 1;
                } else {
                    hi = x;
                }
            }
            lo
        };
        let l = search(true);
        let end = search(false);
        if l < end {
            ranges.push((l, end - 1));
        }
    }
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (l, r) in ranges {
        if let Some(prev) = merged.last_mut()
            && l <= prev.1.saturating_add(1)
        {
            prev.1 = prev.1.max(r);
        } else {
            merged.push((l, r));
        }
    }
    merged
}

// Project each stroke once per edit. Its inclusive intervals are disjoint
// and ordered, so an FFT window can skip the entire history of the stroke.
struct BrushProjection {
    bins: Vec<Vec<(usize, usize)>>,
}
impl BrushProjection {
    fn new(part: &Shape, bin: f32) -> Option<Self> {
        let Shape::Brush { points, samples, hz } = part else { return None };
        let bins = (0..=HOP).map(|k| brush_support(points, *samples, *hz, k as f32 * bin, bin)).collect();
        Some(Self { bins })
    }

    fn intersecting(&self, k: usize, first: usize, last: usize) -> &[(usize, usize)] {
        let ranges = &self.bins[k];
        let start = ranges.partition_point(|&(_, end)| end < first);
        let remaining = &ranges[start..];
        &remaining[..remaining.partition_point(|&(begin, _)| begin <= last)]
    }
}

// Bins sharing a taper use one inverse FFT. A steep stroke can instead
// have one independent taper per bin. Synthesize small groups directly
// from the conjugate pairs, leaving at most 64 full transforms per hop.
struct Reconstruction {
    inv: Arc<dyn Fft<f32>>,
    work: Vec<Complex32>,
    scratch: Vec<Complex32>,
    roots: Vec<Complex32>,
    partials: Vec<(usize, Complex32)>,
}
impl Reconstruction {
    fn new() -> Self {
        let inv = FftPlanner::new().plan_fft_inverse(SIZE);
        let roots = (0..SIZE)
            .map(|n| {
                let (sin, cos) = (std::f64::consts::TAU * n as f64 / SIZE as f64).sin_cos();
                Complex32::new(cos as f32, sin as f32)
            })
            .collect();
        let scratch = vec![Complex32::default(); inv.get_inplace_scratch_len()];
        Self { inv, work: vec![Complex32::default(); SIZE], scratch, roots, partials: Vec::new() }
    }

    fn render(&mut self, bins: &[(usize, f32)], delta: impl Fn(usize) -> Complex32) {
        self.partials.clear();
        if bins.len() < 16 {
            for &(k, gain) in bins {
                let scale = if k == 0 || k == HOP { gain } else { 2. * gain };
                self.partials.push((k, delta(k) * scale));
            }
        } else {
            self.work.fill(Complex32::default());
            for &(k, gain) in bins {
                self.work[k] = delta(k) * gain;
                if k != 0 && k != HOP {
                    self.work[SIZE - k] = self.work[k].conj();
                }
            }
            self.inv.process_with_scratch(&mut self.work, &mut self.scratch);
        }
    }

    fn sample(&self, n: usize) -> f32 {
        if self.partials.is_empty() {
            return self.work[n].re;
        }
        self.partials
            .iter()
            .map(|&(k, z)| {
                let w = self.roots[(n * k) % SIZE];
                z.re * w.re - z.im * w.im
            })
            .sum()
    }
}

pub fn band_gain(input: &mut [f32], range: std::ops::Range<usize>, rate: u32, hz: (f32, f32), gain: f32) {
    let _ = process(input, range, rate, &Shape::Band(hz.0, hz.1), Change::Gain(gain));
}

type Envelope = (usize, usize, u32, bool, usize);
fn join_intervals(ids: &[(usize, u32)], active: &[(&Shape, usize, usize)]) -> Vec<Envelope> {
    let mut intervals: Vec<_> = ids
        .iter()
        .map(|&(i, b)| {
            let (part, l, h) = active[i];
            (l, h, b, matches!(part, Shape::Lasso(_)), i)
        })
        .collect();
    intervals.sort_unstable_by_key(|x| (x.2, x.3, x.0));
    let mut joined: Vec<(usize, usize, u32, bool, usize)> = Vec::new();
    for (l, h, b, half_open, i) in intervals {
        // A contained selection can sort between consecutive pieces. Match
        // the actual edge and reject unrelated bands sharing a fractional bin.
        let previous = joined.iter_mut().rev().find(|prev| {
            if prev.2 != b || prev.3 != half_open {
                return false;
            }
            if !half_open {
                return l <= prev.1;
            }
            if l != prev.1 {
                return false;
            }
            let left = active[prev.4].0;
            let right = active[i].0;
            if std::ptr::eq(left, right) {
                return true;
            }
            let rhs = right.spans(l);
            left.spans(l.saturating_sub(1)).iter().any(|&(a, b)| rhs.iter().any(|&(c, d)| a.max(c) < b.min(d)))
        });
        if let Some(last) = previous {
            last.1 = last.1.max(h);
            last.4 = i;
        } else {
            joined.push((l, h, b, half_open, i));
        }
    }
    joined
}
fn reference_frames(analysis: &mut Analysis, input: &[f32], range: &std::ops::Range<usize>, change: Change) -> Result<Vec<Reference>, &'static str> {
    let mut refs = Vec::new();
    match change {
        Change::Repair(strength) => {
            if !(0.0..=1.0).contains(&strength) {
                return Err("Invalid repair strength");
            }
            if range.start >= SIZE {
                refs.push(Reference::new(analysis, input, range.start - HOP));
            }
            if input.len() - range.end >= SIZE {
                refs.push(Reference::new(analysis, input, range.end + HOP));
            }
            if refs.is_empty() {
                return Err("Leave at least 2048 unselected samples before or after the repair");
            }
        }
        Change::Gain(g) if !g.is_finite() => return Err("Invalid spectral gain"),
        _ => {}
    }
    Ok(refs)
}
/// Process only the selected interval. No writes occur on validation failure.
pub fn process(input: &mut [f32], range: std::ops::Range<usize>, rate: u32, shape: &Shape, change: Change) -> Result<(), &'static str> {
    process_padded(input, range, rate, shape, change, 0)
}
pub fn process_padded(
    input: &mut [f32],
    range: std::ops::Range<usize>,
    rate: u32,
    shape: &Shape,
    change: Change,
    pad: usize,
) -> Result<(), &'static str> {
    if range.is_empty() || range.end > input.len() || rate == 0 {
        return Err("Invalid spectral range");
    }
    let bin = rate as f32 / SIZE as f32;
    let mut analysis = Analysis::default();
    let refs = reference_frames(&mut analysis, input, &range, change)?;
    let mut covered = false;
    let mut reconstruction = Reconstruction::new();
    let mut diff = vec![0.0; range.len()];
    let ramp = (rate as usize / 500).max(1).min(range.len().div_ceil(2));
    let mut spans = Vec::new();
    shape.write_intervals(&mut spans);
    if spans.is_empty() {
        return Err("Draw a wider spectral selection");
    }
    let projections: Vec<_> = spans.iter().map(|&(shape, _, _)| BrushProjection::new(shape, bin)).collect();

    for center in (range.start / HOP * HOP..range.end.saturating_add(HOP)).step_by(HOP) {
        analysis.frame(input, center);
        let left = range.start.max(center.saturating_sub(HOP));
        let right = range.end.min(center + HOP);
        if left >= right {
            continue;
        }
        let mut owners = vec![Vec::<(usize, u32)>::new(); HOP + 1];

        let mut active = spans.clone();
        let mut brush_keys = std::collections::BTreeMap::new();
        let mut envelopes = std::collections::BTreeMap::new();
        for (index, (&(part, start, end), brush)) in spans.iter().zip(&projections).enumerate() {
            let first = left.saturating_sub(pad).max(start);
            let last = (right - 1).saturating_sub(pad).min(end);
            if first > last {
                continue;
            }
            // Evaluate inside this shape, even when the window center falls
            // outside it. Lasso intersections are half-open at the right edge.
            let bands = if brush.is_some() {
                part.column_spans(first, last)
            } else {
                part.analysis_spans(center.saturating_sub(pad), first, last, start, end)
            };
            // Shapes with identical tapers share one owner. In interior
            // windows even differently sized shapes share the outer ramp.
            let flat = left.saturating_sub(pad) >= start.saturating_add(ramp) && right.saturating_sub(pad).saturating_add(ramp) <= end;
            let index = if flat && !matches!(part, Shape::Brush { .. }) { *envelopes.entry(()).or_insert(index) } else { index };
            for (lo, hi) in bands {
                let low = (lo / bin).floor() as usize;
                let high = ((hi / bin).ceil() as usize).min(HOP);
                for (k, owners_at_bin) in owners.iter_mut().enumerate().take(high + 1).skip(low) {
                    let f = k as f32 * bin;
                    let weight = 1.0 - (lo - f).max(f - hi).max(0.0) / bin;
                    if weight > 0. {
                        if let Some(projected) = brush {
                            for &(l, h) in projected.intersecting(k, first, last) {
                                // Once both tapers lie outside this frame the
                                // absolute stroke endpoints have no effect.
                                let flat =
                                    left.saturating_sub(pad) >= l.saturating_add(ramp) && (right - 1).saturating_sub(pad).saturating_add(ramp) <= h;
                                let key = (!flat).then_some((l, h));
                                let owner = *brush_keys.entry(key).or_insert_with(|| {
                                    active.push((part, l, h));
                                    active.len() - 1
                                });
                                owners_at_bin.push((owner, weight.to_bits()));
                            }
                            continue;
                        }
                        if let Some((_, bits)) = owners_at_bin.last_mut().filter(|(owner, _)| *owner == index) {
                            *bits = f32::from_bits(*bits).max(weight).to_bits();
                        } else {
                            owners_at_bin.push((index, weight.to_bits()));
                        }
                    }
                }
            }
        }
        // Reconstruct disjoint bin groups once. Only shapes selecting those
        // bins contribute to their common envelope, including in overlaps.
        let mut groups = std::collections::BTreeMap::<Vec<(usize, u32)>, Vec<(usize, f32)>>::new();
        for (k, mut ids) in owners.into_iter().enumerate() {
            ids.sort_unstable();
            ids.dedup_by(|a, b| {
                if a.0 == b.0 {
                    b.1 = b.1.max(a.1);
                    true
                } else {
                    false
                }
            });
            if !ids.is_empty() {
                // Factor scalar weights into the spectrum. A comb-shaped lasso
                // has one envelope even if every edge has a different weight.
                let gain = ids.iter().map(|(_, bits)| *bits).max().unwrap_or(1f32.to_bits());
                for (_, bits) in &mut ids {
                    *bits = (f32::from_bits(*bits) / f32::from_bits(gain)).to_bits();
                }
                groups.entry(ids).or_default().push((k, f32::from_bits(gain)));
            }
        }
        for (ids, bins) in groups {
            covered = true;
            reconstruction.render(&bins, |k| {
                let b = analysis.bins[k];
                match change {
                    Change::Gain(g) => b * (g - 1.),
                    Change::Repair(strength) => (replacement(&refs, k, center, b) - b) * strength,
                }
            });
            let joined = join_intervals(&ids, &active);
            let lo = joined.iter().map(|e| e.0).min().unwrap_or_default();
            let hi = joined.iter().map(|e| e.1).max().unwrap_or_default();
            let from = left.max(lo.saturating_add(pad));
            let to = right.min(hi.saturating_add(pad).saturating_add(1));
            for pos in from..to {
                let at = pos.saturating_sub(pad);
                let mut envelope = 0.0_f32;
                let outer = (pos - range.start + 1).min(range.end - pos) as f32 / ramp as f32;
                for &(lo, hi, bits, half_open, _) in &joined {
                    if at == hi && half_open {
                        continue;
                    }
                    if !(lo..=hi).contains(&at) {
                        continue;
                    }
                    let width = ramp.min((hi - lo) / 2).max(1);
                    let edge = (at - lo + 1).min(hi.saturating_sub(at).saturating_add(usize::from(!half_open))).min(width);
                    envelope = envelope.max(f32::from_bits(bits) * (edge as f32 / width as f32).min(outer));
                }

                diff[pos - range.start] += reconstruction.sample(pos + HOP - center) / SIZE as f32 * envelope;
            }
        }
    }
    if !covered {
        return Err("Draw a wider spectral selection");
    }
    if input[range.clone()].iter().zip(&diff).any(|(s, d)| !(s + d).is_finite()) {
        return Err("Spectral result is out of range");
    }
    for (sample, delta) in input[range].iter_mut().zip(diff) {
        *sample += delta;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_lasso_tab_only_changes_its_own_time_interval() {
        let mut audio = vec![0.2; 8192];
        let shape =
            Shape::Lasso(vec![(2048, 6000.), (6144, 6000.), (6144, 3000.), (3640, 3000.), (3640, 0.), (3240, 0.), (3240, 3000.), (2048, 3000.)]);
        process(&mut audio, 2048..6144, 48000, &shape, Change::Gain(0.)).unwrap();
        assert!((audio[3072] - 0.2).abs() < 0.001);
        assert!(audio[3440].abs() < 0.001);
        assert!((audio[4096] - 0.2).abs() < 0.001);
    }

    #[test]
    fn pinched_lasso_leaves_the_empty_sample_untouched() {
        let shape = Shape::Lasso(vec![(3000, 0.), (5000, 1875.), (5000, 0.), (3000, 1875.)]);
        let mut audio: Vec<_> = (0..8192).map(|i| (std::f32::consts::TAU * ((i * 20) % SIZE) as f32 / SIZE as f32).cos()).collect();
        let original = audio[4000];
        process(&mut audio, 2048..6144, 48000, &shape, Change::Gain(0.)).unwrap();
        assert_eq!(original, audio[4000]);
    }

    #[test]
    fn a_common_edge_joins_but_overlap_preserves_both_tapers() {
        let area = |a, b| Shape::Lasso(vec![(a, 0.), (b, 0.), (b, 120.), (a, 120.)]);
        let render = |shape| {
            let mut x = vec![0.2; 8192];
            process(&mut x, 2048..6144, 48000, &shape, Change::Gain(0.)).unwrap();
            x
        };
        let joined = render(Shape::Union(vec![area(3000, 4096), area(4096, 5200)]));
        assert!(joined[4096].abs() < 0.001);
        let extra = render(Shape::Union(vec![area(3000, 4000), area(3999, 4100), area(4000, 5000)]));
        assert!(extra[4000].abs() < 0.001);
        let short = render(area(3000, 3024));
        let overlap = render(Shape::Union(vec![area(3000, 3024), area(3023, 3400)]));
        assert!((short[3012] - overlap[3012]).abs() < 0.001);
    }

    #[test]
    fn crossing_lasso_is_not_lost_between_midpoint_probes() {
        let shape =
            Shape::Lasso(vec![(4096, 4096.), (4224, 4096.), (4224, 16641.), (4096, 1.), (4096, 16384.), (4224, 0.), (4224, 4225.), (4096, 4225.)]);
        assert!(!shape.analysis_spans(4160, 4096, 4223, 4096, 4224).is_empty());
    }
    #[test]
    fn an_edit_preserves_the_other_tone_and_every_sample_outside() {
        let sine = |k: usize, i: usize| (std::f32::consts::TAU * ((i * k) % SIZE) as f32 / SIZE as f32).sin();
        let mut x: Vec<_> = (0..SIZE * 6).map(|i| 0.5 * (sine(44, i) + sine(201, i))).collect();
        let before = x.clone();
        let mut a = Analysis::default();
        let stereo = vec![x.clone(), x.iter().map(|v| -*v).collect()];
        let peak = a.magnitudes(&stereo, SIZE);
        assert!((peak[44] - 0.5).abs() < 0.001);
        band_gain(&mut x, 501..SIZE * 5, 48000, (900.0, 1200.0), 0.1);
        assert_eq!(before[..501], x[..501]);
        assert_eq!(before[SIZE * 5..], x[SIZE * 5..]);
        let edited = a.magnitudes(&[x], SIZE * 3);
        assert!((edited[44] - 0.05).abs() < 0.001);
        assert!((edited[201] - 0.5).abs() < 0.001);
    }

    #[test]
    fn lasso_follows_a_diagonal_and_respects_concavities() {
        let lasso = Shape::Lasso(vec![(0, 100.0), (100, 900.0), (100, 1600.0), (0, 400.0)]);
        assert_eq!(lasso.spans(50), vec![(400.0, 900.0)]);
        let c = Shape::Lasso(vec![(0, 0.0), (9, 0.0), (9, 4.0), (3, 4.0), (3, 16.0), (9, 16.0), (9, 25.0), (0, 25.0)]);
        assert_eq!(c.spans(5), vec![(0.0, 4.0), (16.0, 25.0)]);
    }

    #[test]
    fn waveform_lobe_between_regular_probes() {
        let area = Shape::Lasso(vec![(0, 0.), (3080, 0.), (3080, 6000.), (3580, 6000.), (3580, 0.), (8192, 0.)]);
        assert_eq!(area.analysis_spans(4096, 2048, 6143, 0, 8192), vec![(0., 6000.)]);
        assert!(area.analysis_spans(1024, 0, 2047, 0, 8192).is_empty());
    }
    #[test]
    fn waveform_pinched_lasso_has_a_cross_section() {
        let shape = Shape::Lasso(vec![(100, 100.), (200, 500.), (200, 100.), (100, 500.)]);
        assert!(shape.spans(150).is_empty());
        assert!(!shape.analysis_spans(0, 100, 200, 100, 200).is_empty());
    }
    #[test]
    fn waveform_tapered_lasso_keeps_its_tip_and_excludes_the_end() {
        let mut a = vec![0.2; 8192];
        let lasso = Shape::Lasso(vec![(4100, 0.), (8000, 0.), (8000, 120.)]);
        process(&mut a, 2048..8192, 48000, &lasso, Change::Gain(0.)).unwrap();
        assert!(a[4200].abs() < 0.06);
        assert_eq!(a[8000], 0.2);
    }
    #[test]
    fn waveform_shared_edge_keeps_the_surviving_bin_weight() {
        let low = Shape::Lasso(vec![(3000, 0.), (4500, 0.), (4500, 120.), (3000, 120.)]);
        let high = || Shape::Lasso(vec![(4000, 125.), (6000, 125.), (6000, 4000.), (4000, 4000.)]);
        let mut a: Vec<f32> = (0..8192).map(|i| (std::f32::consts::TAU * 5. * i as f32 / SIZE as f32).sin()).collect();
        let mut b = a.clone();
        process(&mut a, 2048..6144, 48000, &Shape::Union(vec![low, high()]), Change::Gain(0.)).unwrap();
        process(&mut b, 2048..6144, 48000, &high(), Change::Gain(0.)).unwrap();
        for i in 4501..5100 {
            assert!((a[i] - b[i]).abs() < 0.00001)
        }
    }
    #[test]
    fn waveform_overlap_keeps_each_taper_and_covers_wide_shapes() {
        let low = || Shape::Lasso(vec![(3000, 0.), (5100, 0.), (5100, 120.), (3000, 120.)]);
        let high = Shape::Lasso(vec![(4000, 3000.), (6000, 3000.), (6000, 4000.), (4000, 4000.)]);
        let mut a = vec![0.2; 8192];
        let mut b = a.clone();
        process(&mut a, 2048..6144, 48000, &Shape::Union(vec![low(), high]), Change::Gain(0.)).unwrap();
        process(&mut b, 2048..6144, 48000, &low(), Change::Gain(0.)).unwrap();
        assert!(a[5000].abs() < 0.01);
        assert!(a[5099] > 0.18);
        for i in 5000..5100 {
            assert!((a[i] - b[i]).abs() < 0.0001);
        }
    }
    #[test]
    fn waveform_union_does_not_spill_between_frequency_bands() {
        let low = Shape::Lasso(vec![(3000, 0.), (4500, 0.), (4500, 120.), (3000, 120.)]);
        let high = || Shape::Lasso(vec![(4600, 3000.), (5400, 3000.), (5400, 4000.), (4600, 4000.)]);
        let mut a = vec![0.2; 8192];
        let mut b = a.clone();
        process(&mut a, 2048..6144, 48000, &Shape::Union(vec![low, high()]), Change::Gain(0.)).unwrap();
        process(&mut b, 2048..6144, 48000, &high(), Change::Gain(0.)).unwrap();
        assert_eq!(&a[4600..5400], &b[4600..5400]);
        assert!(a[4096] < 0.15);
    }
    #[test]
    fn adjacent_sample_brush_reaches_the_displayed_partial() {
        let mut audio: Vec<f32> = (0..8192).map(|i| (std::f32::consts::TAU * ((i * 44) % SIZE) as f32 / SIZE as f32).cos()).collect();
        let outside = [audio[4048], audio[4145]];
        let brush = Shape::Brush { points: vec![(4096, 0.), (4097, 24000.)], samples: 48, hz: 120. };
        process(&mut audio, 2048..6144, 48000, &brush, Change::Gain(0.)).unwrap();
        assert!(audio[4096].abs() < 0.002);
        assert!((audio[4048] - outside[0]).abs() < 0.0001 && (audio[4145] - outside[1]).abs() < 0.0001);
    }
    #[test]
    fn swept_bin_intervals_agree_with_visible_columns_in_both_directions() {
        let brush = Shape::Brush { points: vec![(2, 0.), (3, 24000.), (89, 0.), (92, 0.), (92, 6000.), (90, 2000.)], samples: 3, hz: 120. };
        let bin = 48000. / SIZE as f32;
        let projected = BrushProjection::new(&brush, bin).unwrap();
        for x in 0..100 {
            let bands = brush.spans(x);
            for k in 0..=HOP {
                let f = k as f32 * bin;
                let visible = bands.iter().any(|&(lo, hi)| (lo - f).max(f - hi) < bin);
                assert_eq!(!projected.intersecting(k, x, x).is_empty(), visible, "sample {x} bin {k}");
            }
        }
    }
    #[test]
    fn independent_partials_sum_to_the_same_wave_as_a_dense_spectrum() {
        let delta = |k| Complex32::new(0.5 + (k % 11) as f32 * 0.1, if k == 0 || k == HOP { 0. } else { 0.25 });
        let mut reconstruction = Reconstruction::new();
        let bins: Vec<_> = (0..=HOP).step_by(32).map(|k| (k, 0.7)).collect();
        reconstruction.render(&bins, delta);
        let full: Vec<_> = (0..SIZE).map(|n| reconstruction.sample(n)).collect();
        let mut split = vec![0.; SIZE];
        for small in bins.chunks(3) {
            reconstruction.render(small, delta);
            for (n, v) in split.iter_mut().enumerate() {
                *v += reconstruction.sample(n);
            }
        }
        for (one, many) in full.iter().zip(split) {
            assert!((one - many).abs() < 0.0001);
        }
    }
    #[test]
    fn brush_sweep_cannot_repair_a_tone_before_reaching_it() {
        let mut x = vec![0.; 8192];
        for (i, v) in x[2048..6144].iter_mut().enumerate() {
            *v = (std::f32::consts::TAU * ((i * 44) % SIZE) as f32 / SIZE as f32).sin();
        }
        let before = x[3800];
        let shape = Shape::Brush { points: vec![(3000, 0.), (4000, 0.), (4200, 4000.), (4400, 0.), (6000, 0.)], samples: 48, hz: 120. };
        process(&mut x, 2048..6144, 48000, &shape, Change::Repair(1.)).unwrap();
        assert!((x[3800] - before).abs() < 0.0001);
    }
    #[test]
    fn waveform_dab_between_hops() {
        let mut x = vec![0.2; SIZE * 6];
        let at = SIZE * 2 + HOP / 2;
        let shape = Shape::Brush { points: vec![(at, 0.)], samples: 12, hz: 120. };
        process(&mut x, SIZE..SIZE * 4, 48000, &shape, Change::Gain(0.)).unwrap();
        assert!(x[at] < 0.15);
        assert_eq!(x[at - 13], 0.2);
        assert_eq!(x[at + 13], 0.2);
        assert!(x[at - 12] > 0.17);
        let mut y = vec![0.2; SIZE * 6];
        process(&mut y, SIZE..SIZE * 4, 48000, &Shape::Union(vec![shape]), Change::Gain(0.)).unwrap();
        assert_eq!(x, y);
    }
    #[test]
    fn brush_rebuilds_a_missing_partial_and_removes_a_burst() {
        let sine = |k: usize, i: usize| (std::f32::consts::TAU * ((i * k) % SIZE) as f32 / SIZE as f32).sin();
        let range = SIZE * 2..SIZE * 6;
        let mut x: Vec<_> =
            (0..SIZE * 8).map(|i| 0.2 * sine(220, i) + if range.contains(&i) { 0.6 * sine(48, i) } else { 0.3 * sine(40, i) }).collect();
        let old = x.clone();
        let brush = Shape::Brush { points: vec![(SIZE * 4, 1030.0)], samples: SIZE * 2, hz: 220.0 };
        process(&mut x, range.clone(), 48000, &brush, Change::Repair(1.0)).unwrap();
        assert_eq!(old[..range.start], x[..range.start]);
        assert_eq!(old[range.end..], x[range.end..]);
        let p = Analysis::default().magnitudes(&[x], SIZE * 4);
        assert!(p[48] < 0.001 && (p[40] - 0.3).abs() < 0.001 && (p[220] - 0.2).abs() < 0.001, "{} {} {}", p[48], p[40], p[220]);
    }
}
