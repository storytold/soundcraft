//! What is selected in a sound's spectrum: areas of time and frequency.

/// A place in the spectrum: seconds from the start of the sound, and Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub at: f64,
    pub hz: f64,
}

impl Spot {
    /// The height in a picture whose frequencies go up by octaves.
    fn octave(self) -> f64 {
        octave(self.hz)
    }
}

fn octave(hz: f64) -> f64 {
    hz.max(1.0).log2()
}

/// Frequencies from one to another, in Hz.
pub type Span = (f64, f64);

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    /// Between two opposite corners.
    Box(Spot, Spot),
    /// Inside a line drawn around it.
    Lasso(Vec<Spot>),
    /// Along a line drawn with a round brush, this many seconds and octaves in radius.
    Brush { path: Vec<Spot>, seconds: f64, octaves: f64 },
    /// Frequencies for every `step` seconds from `start` on, as [`super::alike`] finds them.
    Cells { start: f64, step: f64, spans: Vec<Vec<Span>> },
}

impl Shape {
    /// The seconds it goes from and to.
    fn extent(&self) -> Option<Span> {
        let around = |spots: &[Spot], by: f64| {
            let (from, to) = spots.iter().fold((f64::MAX, f64::MIN), |(a, b), s| (a.min(s.at), b.max(s.at)));
            (from <= to).then_some((from - by, to + by))
        };
        match self {
            Shape::Box(a, b) => around(&[*a, *b], 0.0),
            Shape::Lasso(line) => around(line, 0.0),
            Shape::Brush { path, seconds, .. } => around(path, *seconds),
            Shape::Cells { start, step, spans } => (!spans.is_empty()).then(|| (start - step / 2.0, start + step * (spans.len() as f64 - 0.5))),
        }
    }

    /// Adds the frequencies it has at `at` seconds.
    fn spans(&self, at: f64, out: &mut Vec<Span>) {
        match self {
            Shape::Box(a, b) => {
                if (a.at.min(b.at)..=a.at.max(b.at)).contains(&at) {
                    out.push((a.hz.min(b.hz), a.hz.max(b.hz)));
                }
            }
            Shape::Lasso(line) => lasso(line, at, out),
            Shape::Brush { path, seconds, octaves } => {
                let first = path.first().map(|p| (*p, *p));
                for (a, b) in first.into_iter().chain(path.windows(2).map(|w| (w[0], w[1]))) {
                    out.extend(stroke(a, b, at, *seconds, *octaves));
                }
            }
            Shape::Cells { start, step, spans } => {
                let i = ((at - start) / step).round();
                if i >= 0.0
                    && let Some(here) = spans.get(i as usize)
                {
                    out.extend_from_slice(here);
                }
            }
        }
    }
}

/// Where a vertical line at `at` is inside the closed `line`: between its 1st and 2nd crossing, its 3rd and 4th...
fn lasso(line: &[Spot], at: f64, out: &mut Vec<Span>) {
    let next = line.iter().cycle().skip(1);
    let mut crossings: Vec<f64> = line
        .iter()
        .zip(next)
        .filter(|(a, b)| (a.at <= at) != (b.at <= at))
        .map(|(a, b)| a.octave() + (b.octave() - a.octave()) * (at - a.at) / (b.at - a.at))
        .collect();
    crossings.sort_by(f64::total_cmp);
    out.extend(crossings.as_chunks::<2>().0.iter().map(|c| (c[0].exp2(), c[1].exp2())));
}

/// Where a vertical line at `at` is in the stroke from `a` to `b`.
fn stroke(a: Spot, b: Spot, at: f64, seconds: f64, octaves: f64) -> Option<Span> {
    if seconds <= 0.0 || octaves <= 0.0 {
        return None;
    }
    // In brush radii, where the brush is a circle.
    let (ax, ay) = ((a.at - at) / seconds, a.octave() / octaves);
    let (bx, by) = ((b.at - at) / seconds, b.octave() / octaves);
    let mut found: Option<Span> = None;
    let mut add = |low: f64, high: f64| found = Some(found.map_or((low, high), |(l, h)| (l.min(low), h.max(high))));
    for (x, y) in [(ax, ay), (bx, by)] {
        if x.abs() <= 1.0 {
            let half = (1.0 - x * x).sqrt();
            add(y - half, y + half);
        }
    }
    // The straight sides, a radius off the line on both sides of it.
    let (dx, dy) = (bx - ax, by - ay);
    let long = dx.hypot(dy);
    if long > 1e-9 && dx.abs() > 1e-9 {
        for side in [-1.0, 1.0] {
            let (ox, oy) = (-dy / long * side, dx / long * side);
            let along = -(ax + ox) / dx;
            if (0.0..=1.0).contains(&along) {
                let y = ay + oy + dy * along;
                add(y, y);
            }
        }
    }
    found.map(|(low, high)| ((low * octaves).exp2(), (high * octaves).exp2()))
}

/// Shapes taken together, with the overtones of each.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Selection {
    pub shapes: Vec<Shape>,
    /// How many overtones are selected with what the shapes have: the same width around 2, 3, 4... times its frequency.
    pub overtones: u8,
    /// Everything but that.
    pub inverted: bool,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.shapes.is_empty()
    }

    /// The seconds the shapes go from and to.
    pub fn extent(&self) -> Option<Span> {
        self.shapes.iter().filter_map(Shape::extent).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
    }

    /// The frequencies the shapes have around `at`, `step` seconds in all, in order and apart from each other. What is
    /// shorter than that is found as well.
    pub fn spans(&self, at: f64, step: f64) -> Vec<Span> {
        let mut found = Vec::new();
        for shape in &self.shapes {
            let Some((from, to)) = shape.extent() else { continue };
            let near = at.clamp(from, to);
            if (near - at).abs() > step / 2.0 {
                continue;
            }
            for at in [near, at - step / 3.0, at + step / 3.0] {
                shape.spans(at, &mut found);
            }
        }
        let own = found.len();
        for i in 0..own {
            let (low, high) = found[i];
            let centre = (low + high) / 2.0;
            found.extend((1..=self.overtones).map(|n| (low + centre * f64::from(n), high + centre * f64::from(n))));
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut apart: Vec<Span> = Vec::with_capacity(found.len());
        for (low, high) in found {
            match apart.last_mut() {
                Some(last) if low <= last.1 => last.1 = last.1.max(high),
                _ => apart.push((low, high)),
            }
        }
        apart
    }

    /// How much of each frequency bin, `wide` Hz apart, is selected around `at`: 0 to 1.
    pub(super) fn weights(&self, at: f64, step: f64, wide: f64, out: &mut [f32]) {
        out.fill(0.0);
        for (low, high) in self.spans(at, step) {
            let (low, high) = (low / wide + 0.5, high / wide + 0.5);
            let last = (high.floor() as usize).min(out.len().saturating_sub(1));
            for (k, w) in out.iter_mut().enumerate().take(last + 1).skip(low.floor() as usize) {
                *w += (high.min(k as f64 + 1.0) - low.max(k as f64)).max(0.0) as f32;
            }
        }
        for w in out {
            *w = if self.inverted { 1.0 - w.min(1.0) } else { w.min(1.0) };
        }
    }

    /// How wide the shapes are, in Hz: the middle one of what they have over their time.
    pub(super) fn width(&self) -> f64 {
        let Some((from, to)) = self.extent() else { return 0.0 };
        let alone = Selection { shapes: self.shapes.clone(), ..Selection::default() };
        let step = (to - from) / 32.0;
        let mut widths: Vec<f64> =
            (0..32).flat_map(|i| alone.spans(from + step * (f64::from(i) + 0.5), step)).map(|(low, high)| high - low).collect();
        widths.sort_by(f64::total_cmp);
        widths.get(widths.len() / 2).copied().unwrap_or(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spot(at: f64, hz: f64) -> Spot {
        Spot { at, hz }
    }

    fn one(shape: Shape) -> Selection {
        Selection { shapes: vec![shape], ..Selection::default() }
    }

    #[test]
    fn shapes_have_their_frequencies_at_a_time() {
        let square = one(Shape::Box(spot(2.0, 800.0), spot(1.0, 200.0)));
        assert_eq!(square.spans(1.5, 0.01), [(200.0, 800.0)]);
        assert!(square.spans(2.5, 0.01).is_empty());
        // A diamond from 100 to 1600 Hz, whose waist is at 400 Hz; and one with two parts at 1.5 s.
        let diamond = one(Shape::Lasso(vec![spot(0.0, 400.0), spot(1.0, 1600.0), spot(2.0, 400.0), spot(1.0, 100.0)]));
        let (low, high) = diamond.spans(0.5, 1e-9)[0];
        assert!((low - 200.0).abs() < 0.1 && (high - 800.0).abs() < 0.1, "{low} {high}");
        // A level stroke: straight in its middle, round at its ends.
        let brush = one(Shape::Brush { path: vec![spot(1.0, 1000.0), spot(3.0, 1000.0)], seconds: 0.5, octaves: 1.0 });
        let (low, high) = brush.spans(2.0, 1e-9)[0];
        assert!((low - 500.0).abs() < 0.1 && (high - 2000.0).abs() < 0.1, "{low} {high}");
        let (low, high) = brush.spans(0.7, 1e-9)[0];
        assert!(low > 500.0 && high < 2000.0);
        assert!(brush.spans(0.4, 1e-9).is_empty());
        assert_eq!(brush.extent(), Some((0.5, 3.5)));
    }

    #[test]
    fn overtones_keep_the_width_and_parts_that_meet_are_one() {
        let mut s = one(Shape::Box(spot(0.0, 90.0), spot(1.0, 110.0)));
        s.overtones = 2;
        assert_eq!(s.spans(0.5, 0.1), [(90.0, 110.0), (190.0, 210.0), (290.0, 310.0)]);
        s.shapes.push(Shape::Box(spot(0.0, 100.0), spot(1.0, 130.0)));
        s.overtones = 0;
        assert_eq!(s.spans(0.5, 0.1), [(90.0, 130.0)]);
        let mut w = [0.0; 5];
        s.weights(0.5, 0.1, 40.0, &mut w);
        assert_eq!(w, [0.0, 0.0, 0.25, 0.75, 0.0]);
        s.inverted = true;
        s.weights(0.5, 0.1, 40.0, &mut w);
        assert_eq!(w, [1.0, 1.0, 0.75, 0.25, 1.0]);
    }

    #[test]
    fn a_shape_shorter_than_a_step_is_found() {
        let click = one(Shape::Box(spot(1.004, 20.0), spot(1.005, 20_000.0)));
        assert_eq!(click.spans(1.0, 0.02).len(), 1);
        assert!(click.spans(1.02, 0.02).is_empty());
    }
}
