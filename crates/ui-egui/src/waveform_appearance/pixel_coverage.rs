//! Experimental pixel-box coverage for the existing piecewise-linear peak fill.
use egui::{Color32, Mesh, Rect, pos2};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Edge {
    pub x: f32,
    pub top: f32,
    pub bottom: f32,
}

/// A non-overlapping segment of the waveform. Coordinates are physical pixels.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Segment {
    pub first: Edge,
    pub last: Edge,
}

impl Segment {
    pub fn at(self, x: f32) -> Edge {
        let t = (x - self.first.x) / (self.last.x - self.first.x);
        Edge { x, top: egui::lerp(self.first.top..=self.last.top, t), bottom: egui::lerp(self.first.bottom..=self.last.bottom, t) }
    }

    fn crop(self, left: f32, right: f32) -> Option<Self> {
        let left = left.max(self.first.x);
        let right = right.min(self.last.x);
        (left < right).then(|| Self { first: self.at(left), last: self.at(right) })
    }

    fn row_coverage(self, y: f32) -> f32 {
        let top = below_edge(self.first.top, self.last.top, y);
        let bottom = below_edge(self.first.bottom, self.last.bottom, y);
        (top - bottom).max(0.0) * (self.last.x - self.first.x)
    }
}

/// Mean area in pixel row `y` below a linear edge over this fraction of a pixel column.
/// Integrate the clipped ramp in y, then subtract the bottom edge from the top edge.
fn below_edge(a: f32, b: f32, y: f32) -> f32 {
    let lo = y + 1.0 - a.max(b);
    let hi = y + 1.0 - a.min(b);
    if hi <= 0.0 {
        0.0
    } else if lo >= 1.0 {
        1.0
    } else if (hi - lo) <= f32::EPSILON {
        lo.clamp(0.0, 1.0)
    } else {
        let a = lo.max(0.0);
        let b = hi.min(1.0);
        let ramp = (b - a).max(0.0) * (a + b) * 0.5;
        (ramp + (hi - 1.0).max(0.0)) / (hi - lo)
    }
}

pub(super) struct Column<'a> {
    pub(super) left: f32,
    pub(super) width: f32,
    pub(super) parts: &'a [Segment],
    pub(super) from: i32,
    pub(super) to: i32,
    pub(super) inner_from: i32,
    pub(super) inner_to: i32,
}

impl Column<'_> {
    fn coverage(&self, row: i32) -> f32 {
        self.parts.iter().map(|s| s.row_coverage(row as f32)).sum()
    }

    fn for_each_run(&self, mut emit: impl FnMut(i32, f32)) {
        for row in self.from..self.inner_from {
            emit(row, self.coverage(row));
        }
        if self.inner_from < self.inner_to {
            emit(self.inner_from, self.width);
        }
        for row in self.inner_to..self.to {
            emit(row, self.coverage(row));
        }
        emit(self.to, 0.0);
    }
}

pub(super) fn columns(segments: &[Segment], clip: Rect, ppp: f32, mut visit: impl FnMut(Column<'_>)) {
    let Some((first, last)) = segments.first().zip(segments.last()) else { return };
    // Match the integer scissor used by egui's painter. The contour itself stays subpixel.
    let x_min = (clip.min.x * ppp).round().max(first.first.x.floor()) as i32;
    let x_max = (clip.max.x * ppp).round().min(last.last.x.ceil()) as i32;
    let y_min = (clip.min.y * ppp).round() as i32;
    let y_max = (clip.max.y * ppp).round() as i32;
    let mut next = 0;
    let mut parts = Vec::with_capacity(3);
    for x in x_min..x_max {
        let left = x as f32;
        let right = left + 1.0;
        while segments.get(next).is_some_and(|s| s.last.x <= left) {
            next += 1;
        }
        parts.clear();
        parts.extend(segments[next..].iter().take_while(|s| s.first.x < right).filter_map(|s| s.crop(left, right)));
        if parts.is_empty() {
            continue;
        }

        let (mut top, mut bottom) = (f32::INFINITY, f32::NEG_INFINITY);
        let (mut inner_top, mut inner_bottom) = (f32::NEG_INFINITY, f32::INFINITY);
        let mut width = 0.0;
        for s in &parts {
            top = top.min(s.first.top).min(s.last.top);
            bottom = bottom.max(s.first.bottom).max(s.last.bottom);
            inner_top = inner_top.max(s.first.top).max(s.last.top);
            inner_bottom = inner_bottom.min(s.first.bottom).min(s.last.bottom);
            width += s.last.x - s.first.x;
        }
        let from = (top.floor() as i32).max(y_min);
        let to = (bottom.ceil() as i32).min(y_max);
        if from >= to {
            continue;
        }
        let inner_from = (inner_top.ceil() as i32).clamp(from, to);
        let inner_to = (inner_bottom.floor() as i32).clamp(inner_from, to);
        visit(Column { left, width, parts: &parts, from, to, inner_from, inner_to });
    }
}

/// Draw one quad per run of equal coverage in a physical pixel column. Partially covered
/// pixels get one alpha value, even when the top and bottom meet inside the same pixel.
pub(crate) fn mesh(segments: &[Segment], clip: Rect, ppp: f32, color: Color32) -> Mesh {
    let mut mesh = Mesh::default();
    columns(segments, clip, ppp, |column| {
        let mut run = column.from;
        let mut ink = Color32::TRANSPARENT;
        column.for_each_run(|end, coverage| {
            let next = color.gamma_multiply(coverage.clamp(0.0, 1.0));
            if next != ink {
                if run < end && ink != Color32::TRANSPARENT {
                    let x = column.left;
                    mesh.add_colored_rect(Rect::from_min_max(pos2(x / ppp, run as f32 / ppp), pos2((x + 1.0) / ppp, end as f32 / ppp)), ink);
                }
                run = end;
                ink = next;
            }
        });
    });
    mesh
}

#[cfg(any(test, all(feature = "waveform-gpu", not(target_arch = "wasm32"))))]
impl Column<'_> {
    /// The integral of a clipped ramp has a curved part only within one row of an endpoint.
    /// Isolating that integer row leaves affine runs at the other pixel centers.
    fn affine_boundaries(&self) -> Vec<i32> {
        let mut cuts = vec![self.from, self.to];
        for part in self.parts {
            for y in [part.first.top, part.last.top, part.first.bottom, part.last.bottom] {
                let row = y.floor() as i32;
                cuts.push(row.clamp(self.from, self.to));
                cuts.push(row.saturating_add(1).clamp(self.from, self.to));
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        cuts
    }
    #[cfg(all(feature = "waveform-gpu", not(target_arch = "wasm32")))]
    pub(super) fn mask_rows(&self, color: Color32, mut add: impl FnMut(i32, i32)) {
        let visible = |row| color.gamma_multiply(self.coverage(row).clamp(0.0, 1.0)) != Color32::TRANSPARENT;
        for cut in self.affine_boundaries().windows(2) {
            let (first, last) = (cut[0], cut[1] - 1);
            match (visible(first), visible(last)) {
                (true, true) => add(first, last + 1),
                (false, true) => add(first_true(first, last, visible), last + 1),
                (true, false) => add(first, first_true(first, last, |row| !visible(row))),
                (false, false) => {}
            }
        }
    }
}

#[cfg(all(feature = "waveform-gpu", not(target_arch = "wasm32")))]
fn first_true(mut first: i32, mut last: i32, test: impl Fn(i32) -> bool) -> i32 {
    while first < last {
        let middle = first + (last - first) / 2;
        if test(middle) {
            last = middle;
        } else {
            first = middle + 1;
        }
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_gradients_reproduce_coverage_at_rows_between_breakpoints() {
        let edge = |x, top, bottom| Edge { x, top, bottom };
        for height in [4.0, 64.0, 512.0] {
            let edges =
                [edge(0.25, 0.25, 0.67), edge(1.25, height - 1.6, height - 1.2), edge(2.25, height * 0.25, height * 0.85), edge(3.25, 0.9, 2.4)];
            let segments: Vec<_> = edges.windows(2).map(|e| Segment { first: e[0], last: e[1] }).collect();
            let clip = Rect::from_min_max(pos2(0.0, 0.0), pos2(4.0, height));
            let mut interpolated_rows = 0;
            columns(&segments, clip, 1.0, |column| {
                for band in column.affine_boundaries().windows(2) {
                    let first = band[0];
                    let last = band[1] - 1;
                    if last <= first {
                        continue;
                    }
                    let endpoints = column.coverage(first)..=column.coverage(last);
                    for row in first..=last {
                        let t = (row - first) as f32 / (last - first) as f32;
                        let interpolated = egui::lerp(endpoints.clone(), t);
                        assert!((interpolated - column.coverage(row)).abs() < 0.0001, "height {height}, row {row}");
                        interpolated_rows += 1;
                    }
                }
            });
            if height > 4.0 {
                assert!(interpolated_rows > height as usize, "includes genuinely steep spans");
            }
        }
    }
}
