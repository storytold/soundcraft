use egui::{Mesh, Pos2, Rect};
use std::ops::RangeInclusive;

/// The vertical intervals covered by the waveform at each visible grid line.
#[derive(Default)]
pub(crate) struct GridMask {
    lines: Vec<(f32, Vec<RangeInclusive<f32>>)>,
    half_width: f32,
}

impl GridMask {
    pub fn new(positions: &[f32], clip: Rect, half_width: f32) -> Self {
        let (first, last) = (positions.partition_point(|&x| x < clip.min.x), positions.partition_point(|&x| x < clip.max.x));
        Self { lines: positions[first..last].iter().map(|&x| (x, Vec::new())).collect(), half_width }
    }

    /// Intersect grid strokes with the actual fill, outline and feathering triangles.
    pub fn add(&mut self, mesh: &Mesh, clip: Rect) {
        if self.lines.is_empty() {
            return;
        }
        let (triangles, _) = mesh.indices.as_chunks::<3>();
        for triangle in triangles {
            let [a, b, c] = triangle.map(|i| mesh.vertices[i as usize].pos);
            let left = a.x.min(b.x).min(c.x).max(clip.min.x);
            let right = a.x.max(b.x).max(c.x).min(clip.max.x);
            if left >= right {
                continue;
            }
            let start = self.lines.partition_point(|(x, _)| *x + self.half_width < left);
            for (x, spans) in self.lines[start..].iter_mut().take_while(|(x, _)| *x - self.half_width <= right) {
                let lo = (*x - self.half_width).max(left);
                let hi = (*x + self.half_width).min(right);
                if let Some(span) = triangle_span([a, b, c], lo, hi, clip) {
                    spans.push(span);
                }
            }
        }
    }

    #[cfg(all(feature = "waveform-gpu", not(target_arch = "wasm32")))]
    pub(super) fn lines_over_column(&self, left: f32, right: f32) -> std::ops::Range<usize> {
        self.lines.partition_point(|(x, _)| *x + self.half_width < left)..self.lines.partition_point(|(x, _)| *x - self.half_width <= right)
    }

    #[cfg(all(feature = "waveform-gpu", not(target_arch = "wasm32")))]
    pub(super) fn add_rows(&mut self, lines: std::ops::Range<usize>, top: f32, bottom: f32) {
        for (_, spans) in &mut self.lines[lines] {
            spans.push(top..=bottom);
        }
    }

    pub fn finish(&mut self) {
        for (_, spans) in &mut self.lines {
            spans.sort_unstable_by(|a, b| a.start().total_cmp(b.start()));
            let mut merged = 0;
            for i in 0..spans.len() {
                let (start, end) = (*spans[i].start(), *spans[i].end());
                if merged > 0 && start <= *spans[merged - 1].end() {
                    let previous = &mut spans[merged - 1];
                    *previous = *previous.start()..=end.max(*previous.end());
                } else {
                    spans[merged] = start..=end;
                    merged += 1;
                }
            }
            spans.truncate(merged);
        }
    }

    pub fn at(&self, x: f32) -> &[RangeInclusive<f32>] {
        self.lines.binary_search_by(|(pos, _)| pos.total_cmp(&x)).map_or(&[], |i| &self.lines[i].1)
    }
}

fn triangle_span(points: [Pos2; 3], left: f32, right: f32, clip: Rect) -> Option<RangeInclusive<f32>> {
    let (mut top, mut bottom) = (f32::INFINITY, f32::NEG_INFINITY);
    let mut include = |y: f32| {
        top = top.min(y);
        bottom = bottom.max(y);
    };
    for (a, b) in points.into_iter().zip([points[1], points[2], points[0]]) {
        if (left..=right).contains(&a.x) {
            include(a.y);
        }
        let edge = a.x.min(b.x)..a.x.max(b.x);
        for x in [left, right] {
            if edge.contains(&x) {
                include(a.y + (b.y - a.y) * ((x - a.x) / (b.x - a.x)));
            }
        }
    }
    let top = top.max(clip.min.y);
    let bottom = bottom.min(clip.max.y);
    (top < bottom).then_some(top..=bottom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Color32, pos2};

    #[test]
    fn grid_cuts_out_waveform_bands_and_preserves_the_gap_between_them() {
        let selected = Rect::from_min_max(pos2(0.0, 0.0), pos2(20.0, 30.0));
        let positions = [0.0, 5.0, 15.0, 25.0];
        let mut mask = GridMask::new(&positions, selected, 0.75);
        let mut mesh = Mesh::default();
        for (top, bottom) in [(2.0, 6.0), (5.0, 10.0), (17.0, 24.0)] {
            mesh.add_colored_rect(Rect::from_min_max(pos2(2.0, top), pos2(8.0, bottom)), Color32::BLACK);
        }
        mask.add(&mesh, selected);
        mask.finish();

        let [upper, lower] = mask.at(5.0) else { panic!("expected two disjoint waveform bands") };
        assert!(upper.contains(&7.0) && lower.contains(&22.0));
        assert!(upper.end() < lower.start());
        for x in [0.0, 15.0, 25.0] {
            assert!(mask.at(x).is_empty());
        }
    }
}
