//! The level of an edit as the session keeps it. AAF gives a line's points in amplitude and joins them by straight lines
//! in amplitude, or holds each until the next; a clip's gain line is in decibels and joins its points by straight lines
//! there.

/// The clip gain range the editor allows (`clip.gain`, `clip.gain_point`). The bottom is silence.
pub const MIN_DB: f64 = -144.0;
pub const MAX_DB: f64 = 36.0;
/// The most points one clip's gain line gets. Playback looks a level up by walking the line.
pub const MAX_POINTS: usize = 2_000;
/// A straight line in amplitude is drawn as pieces this many decibels high, each of which stays
/// within 0.15 dB of it.
const PIECE_DB: f64 = 3.0;
/// A point is left out when the line passes this close to it. Some editors write a ramp as a point
/// every few milliseconds.
const NEAR_DB: f64 = 0.1;
/// The same, for a line that would keep more than [`MAX_POINTS`].
pub const COARSE_DB: f64 = 1.0;

/// A clip's gain line drawn from the points of an edit's level.
#[derive(Debug)]
pub struct Drawn {
    /// Samples and decibels, with one level at each sample.
    pub line: Vec<(i64, f64)>,
    /// Whether the line is only within [`COARSE_DB`].
    pub coarse: bool,
    /// Whether a level was outside the editor's range.
    pub limited: bool,
}

/// An amplitude in decibels, held to the editor's range, and whether it was outside.
pub fn decibels(amplitude: f64) -> (f64, bool) {
    let exact = if amplitude > 0.0 { 20.0 * amplitude.log10() } else { MIN_DB };
    let db = exact.clamp(MIN_DB, MAX_DB);
    // The points where a line crosses the edge of the range only round past it.
    (db, (db - exact).abs() > 1e-6)
}

/// Draws a gain line through `points` (samples in order, amplitudes), joined by straight lines when `linear`, otherwise each
/// held until the next. `None` for one that moves too much to simplify. Adds to `work` for each point made on the way.
pub fn draw(points: impl Iterator<Item = (i64, f64)> + Clone, linear: bool, work: &mut usize) -> Option<Drawn> {
    draw_bounded(points, linear, work, usize::MAX)
}

/// Like [`draw`], stopping once `work` exceeds `limit`. Check the counter to distinguish
/// exhaustion from a line that cannot be simplified. Both attempts spend the same budget.
pub fn draw_bounded(points: impl Iterator<Item = (i64, f64)> + Clone, linear: bool, work: &mut usize, limit: usize) -> Option<Drawn> {
    if *work > limit {
        return None;
    }
    if let Some(line) = draw_near(points.clone(), linear, NEAR_DB, work, limit) {
        return Some(line);
    }
    if *work > limit {
        return None;
    }
    Some(Drawn { coarse: true, ..draw_near(points, linear, COARSE_DB, work, limit)? })
}

fn draw_near(mut points: impl Iterator<Item = (i64, f64)>, linear: bool, near: f64, work: &mut usize, limit: usize) -> Option<Drawn> {
    let mut limited = false;
    let mut db = |amplitude: f64| {
        let (db, outside) = decibels(amplitude);
        limited |= outside;
        db
    };
    let mut out = Thinned::new(near);
    let mut from = None;
    for to in &mut points {
        *work = work.saturating_add(1);
        if *work > limit {
            return None;
        }
        match from {
            None => {}
            Some(from) if linear => {
                // Reserve every subdivision attempt before the iterator filters out
                // candidates that round to the same sample.
                let candidates = pieces(from, to, work);
                if *work > limit {
                    return None;
                }
                for piece in candidates {
                    out.push((piece.0, db(piece.1)))?;
                }
            }
            Some((_, held)) => out.push((to.0, db(held)))?,
        }
        out.push((to.0, db(to.1)))?;
        from = Some(to);
    }
    // Points at one sample can still take the place of the last point, so the count is checked once they have.
    let line = out.finish();
    (line.len() <= MAX_POINTS).then_some(Drawn { line, coarse: false, limited })
}

/// The points between two (sample, amplitude) points that cut the straight line joining them into
/// pieces at most [`PIECE_DB`] high. Outside the editor's range the line is flat, so the pieces only
/// cover the part inside it, with a point where it enters or leaves. Adds to `work` for each piece it
/// works out, also those too close together to be given.
fn pieces(from: (i64, f64), to: (i64, f64), work: &mut usize) -> impl Iterator<Item = (i64, f64)> + use<> {
    let edge = |db: f64| 10f64.powf(db / 20.0);
    let inside = |gain: f64| gain.clamp(edge(MIN_DB), edge(MAX_DB)).log10() * 20.0;
    let (low, high) = (inside(from.1), inside(to.1));
    let count = ((high - low).abs() / PIECE_DB).ceil() as i64;
    // A level line needs none, and between neighboring samples there is no place for one.
    let tries = if count > 0 && to.0 - from.0 > 1 { count + 1 } else { 0 };
    *work = work.saturating_add(tries as usize);
    let mut last = from.0;
    let places = move |i: i64| {
        let gain = 10f64.powf((low + (high - low) * (i as f64 / count.max(1) as f64)) / 20.0);
        let along = ((gain - from.1) / (to.1 - from.1)).clamp(0.0, 1.0);
        let place = along * (to.0 - from.0) as f64;
        // Where the line enters or leaves the range, the samples on both sides keep the corner sharp.
        let sides = if i == 0 || i == count { [place.floor(), place.ceil()] } else { [place.round(); 2] };
        sides.map(|side| from.0 + side as i64)
    };
    (0..tries).flat_map(places).filter_map(move |at| {
        let new = at > last && at < to.0;
        if new {
            last = at;
        }
        // The line's own level there: near silence, a sample's rounding is many decibels.
        let level = from.1 + (to.1 - from.1) * ((at - from.0) as f64 / (to.0 - from.0) as f64);
        new.then_some((at, level.clamp(edge(MIN_DB), edge(MAX_DB))))
    })
}

/// A line that leaves out points within `near` decibels of what the kept ones draw. Two points at
/// one sample are a step; of more, only the first and the last count.
struct Thinned {
    near: f64,
    kept: Vec<(i64, f64)>,
    held: Option<(i64, f64)>,
    /// The slopes from the last kept point that pass near every point left out since.
    slopes: Option<(f64, f64)>,
}
impl Thinned {
    fn new(near: f64) -> Self {
        Self { near, kept: Vec::new(), held: None, slopes: None }
    }

    /// `None` once the line has more points than [`MAX_POINTS`] already, whatever is still to come. One more may follow
    /// from the point held back, or take the place of the last.
    fn push(&mut self, p: (i64, f64)) -> Option<()> {
        let Some(&(x, y)) = self.kept.last() else {
            self.kept.push(p);
            return Some(());
        };
        let Some(held) = self.held.replace(p) else { return Some(()) };
        if held.0 > x && p.0 > held.0 {
            let run = (held.0 - x) as f64;
            let (low, high) = self.slopes.unwrap_or((f64::NEG_INFINITY, f64::INFINITY));
            let (low, high) = (low.max((held.1 - self.near - y) / run), high.min((held.1 + self.near - y) / run));
            if (low..=high).contains(&((p.1 - y) / (p.0 - x) as f64)) {
                self.slopes = Some((low, high));
                return Some(());
            }
        }
        self.slopes = None;
        self.keep(held);
        (self.kept.len() <= MAX_POINTS).then_some(())
    }

    /// Makes each step a sample wide, as a gain line has one level at each sample.
    fn keep(&mut self, p: (i64, f64)) {
        match self.kept.as_mut_slice() {
            // The level before the step moves a sample earlier, if there is one free.
            [.., (before, _), (last, _)] if *last == p.0 && *before < p.0 - 1 => *last -= 1,
            // The line's first point has nothing before it, but a line holds its first level before it: the level moves
            // a sample earlier too, unless it is at the first sample.
            [(last, _)] if *last == p.0 && p.0 > 0 => *last -= 1,
            [.., last] if last.0 == p.0 => {
                *last = p;
                return;
            }
            _ => {}
        }
        self.kept.push(p);
    }

    fn finish(mut self) -> Vec<(i64, f64)> {
        if let Some(held) = self.held.take() {
            self.keep(held);
        }
        self.kept
    }
}

#[test]
fn exhausted_work_refuses_even_an_empty_line() {
    let mut work = 2;
    assert!(draw_bounded(std::iter::empty(), false, &mut work, 1).is_none());
}
