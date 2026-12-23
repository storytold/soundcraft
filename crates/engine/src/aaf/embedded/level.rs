//! An edit's level: its static gain, and its gain line as the session keeps one. AAF gives a line's
//! points in amplitude and joins them by straight lines in amplitude, or holds each until the next;
//! a clip's gain line is in decibels and joins its points by straight lines there.
use super::samples;
use crate::{Result, aaf::bad};
use craft_aaf::time::Tick;
use std::{cell::Cell, collections::HashMap};

/// The clip gain range the editor allows (`clip.gain`, `clip.gain_point`). The bottom is silence.
pub(super) const MIN_DB: f64 = -144.0;
pub(super) const MAX_DB: f64 = 36.0;
/// The most points one clip's gain line gets. Playback looks a level up by walking the line.
const MAX_POINTS: usize = 2_000;
/// The most line points the import reads and makes for one track's edits.
const MAX_WORK: usize = 10_000_000;
/// A straight line in amplitude is drawn as pieces this many decibels high, each of which stays
/// within 0.15 dB of it.
const PIECE_DB: f64 = 3.0;
/// A point is left out when the line passes this close to it. Some editors write a ramp as a point
/// every few milliseconds.
const NEAR_DB: f64 = 0.1;
/// The same, for a line that would keep more than [`MAX_POINTS`].
pub(super) const COARSE_DB: f64 = 1.0;

/// The gain line of a clip that an edit plays, wholly or in part.
pub(super) struct Line<'a> {
    /// Where in the clip the edit begins.
    pub begins: Tick,
    /// Whether the points join by straight lines; otherwise each holds until the next.
    pub linear: bool,
    /// Offsets from the clip's start and amplitudes.
    pub points: &'a [(Tick, f64)],
}

/// How much of an edit's gain line its session clip has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kept {
    Whole,
    /// Within [`COARSE_DB`].
    Coarse,
    /// None of it: it has an impossible gain, or moves too much to simplify.
    Bypassed,
}

/// What a session clip needs to play at the edit's level.
pub(super) struct Level {
    pub muted: bool,
    pub db: f32,
    /// Offsets from the clip's start and decibels on top of `db`.
    pub line: Vec<(i64, f32)>,
    pub kept: Kept,
    /// Whether a gain was outside the editor's range.
    pub limited: bool,
}

/// Works out the levels of one track's edits. Edits can share a nested clip's line, so each line is
/// checked and sorted once.
#[derive(Default)]
pub(super) struct Levels {
    /// By where the line's points are. `None` has an impossible gain.
    lines: HashMap<*const (Tick, f64), Option<Vec<(i64, f64)>>>,
    work: usize,
}

impl Levels {
    /// The level of an edit with these gains. It is `exact` long, or `len` samples at `rate`.
    pub(super) fn level(&mut self, gain: f64, line: Option<&Line>, exact: Tick, len: i64, rate: u32) -> Result<Level> {
        if !possible(gain) {
            return Err(bad("invalid clip gain"));
        }
        let mut level = Level { muted: gain == 0.0, db: 0.0, line: Vec::new(), kept: Kept::Whole, limited: false };
        if level.muted {
            return Ok(level);
        }
        let limited = Cell::new(false);
        let db = |g: f64| {
            let exact = if g > 0.0 { 20.0 * g.log10() } else { MIN_DB };
            let db = exact.clamp(MIN_DB, MAX_DB);
            // The points where a line crosses the edge of the range only round past it.
            limited.set(limited.get() || (db - exact).abs() > 1e-6);
            db
        };
        let Some(line) = line.filter(|l| !l.points.is_empty()) else {
            level.db = db(gain) as f32;
            level.limited = limited.get();
            return Ok(level);
        };
        let points = self.lines.entry(line.points.as_ptr()).or_insert_with(|| {
            let mut points: Vec<_> = line.points.iter().map(|(t, g)| (t.0, *g)).collect();
            points.sort_by_key(|p| p.0);
            points.iter().all(|p| possible(p.1)).then_some(points)
        });
        let Some(points) = points else {
            level.db = db(gain) as f32;
            level.limited = limited.get();
            level.kept = Kept::Bypassed;
            return Ok(level);
        };
        let (begins, ends) = (line.begins.0, line.begins.0.saturating_add(exact.0));
        let first = points.partition_point(|p| p.0 <= begins);
        let last = points.partition_point(|p| p.0 < ends).max(first);
        let inside = points.get(first..last).unwrap_or_default();
        self.work = self.work.saturating_add(inside.len()).saturating_add(1);
        if self.work > MAX_WORK {
            return Err(bad("too many clip gain points on the track"));
        }
        let starts = (0, between(points, first, begins, line.linear) * gain);
        let stops = (len, between(points, last, ends, line.linear) * gain);
        let mut drawn_pieces = 0;
        let mut draw = |near: f64| {
            let mut out = Thinned::new(near);
            let mut from = starts;
            out.push((0, db(from.1)))?;
            let inside = inside.iter().map(|(t, g)| (samples(Tick(t.saturating_sub(begins)), rate).clamp(0, len), *g * gain));
            for to in inside.chain([stops]) {
                if line.linear {
                    for piece in pieces(from, to, &mut drawn_pieces) {
                        out.push((piece.0, db(piece.1)))?;
                    }
                } else {
                    out.push((to.0, db(from.1)))?;
                }
                out.push((to.0, db(to.1)))?;
                from = to;
            }
            Some(out.finish())
        };
        let (drawn, kept) = match draw(NEAR_DB) {
            Some(drawn) => (drawn, Kept::Whole),
            None => draw(COARSE_DB).map_or((Vec::new(), Kept::Bypassed), |drawn| (drawn, Kept::Coarse)),
        };
        self.work = self.work.saturating_add(drawn_pieces);
        level.kept = kept;
        // A line that never moves is a static gain.
        let flat = drawn.first().map(|p| p.1).filter(|at| drawn.iter().all(|p| (p.1 - at).abs() < 1e-6));
        if kept == Kept::Bypassed {
            // Only the static gain counts now, not what was drawn of the line.
            limited.set(false);
            level.db = db(gain) as f32;
        } else if let Some(flat) = flat {
            level.db = flat as f32;
        } else {
            self.work = self.work.saturating_add(drawn.len());
            level.line = drawn.into_iter().map(|(at, db)| (at, db as f32)).collect();
        }
        level.limited = limited.get();
        Ok(level)
    }
}

fn possible(gain: f64) -> bool {
    gain.is_finite() && gain >= 0.0
}

/// The amplitude at `at`, which lies between the points before and from `next`. The first and the
/// last point hold outward.
fn between(points: &[(i64, f64)], next: usize, at: i64, linear: bool) -> f64 {
    let before = next.checked_sub(1).and_then(|i| points.get(i));
    match (before, points.get(next)) {
        (Some(a), Some(b)) if linear && b.0 > a.0 => a.1 + (b.1 - a.1) * ((at.saturating_sub(a.0)) as f64 / (b.0.saturating_sub(a.0)) as f64),
        (Some(p), _) | (None, Some(p)) => p.1,
        (None, None) => 1.0,
    }
}

/// The points between two (sample, amplitude) points that cut the straight line joining them into
/// pieces at most [`PIECE_DB`] high. Outside the editor's range the line is flat, so the pieces only
/// cover the part inside it, with a point where it enters or leaves. Adds to `work` for each piece it
/// works out, also those too close together to be given.
fn pieces(from: (i64, f64), to: (i64, f64), work: &mut usize) -> impl Iterator<Item = (i64, f64)> {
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
/// one sample are a step.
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

    /// `None` once the line has too many points.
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
        self.kept.push(held);
        (self.kept.len() < MAX_POINTS).then_some(())
    }

    /// The line with each step a sample wide, as a gain line has one level at each sample.
    fn finish(mut self) -> Vec<(i64, f64)> {
        self.kept.extend(self.held);
        let mut line: Vec<(i64, f64)> = Vec::with_capacity(self.kept.len());
        for (at, db) in self.kept {
            match line.as_slice() {
                // The level before the step moves a sample earlier, if there is one free.
                [.., (before, _), (last, _)] if *last == at && *before < at - 1 => {
                    if let Some(p) = line.last_mut() {
                        p.0 = at - 1;
                    }
                }
                [.., (last, _)] if *last == at => {
                    line.pop();
                }
                _ => {}
            }
            line.push((at, db));
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    fn at(samples: i64) -> Tick {
        Tick::from_units(samples, i64::from(RATE))
    }
    /// The level of an edit `len` samples long, beginning `begins` into a clip with this line.
    fn level(gain: f64, begins: i64, linear: bool, points: &[(i64, f64)], len: i64) -> Level {
        let points: Vec<_> = points.iter().map(|&(t, g)| (at(t), g)).collect();
        Levels::default().level(gain, Some(&Line { begins: at(begins), linear, points: &points }), at(len), len, RATE).unwrap()
    }
    /// The amplitude the session plays at `rel`.
    fn plays(l: &Level, rel: i64) -> f64 {
        use soundcraft_model::{Clip, ClipId, SourceId};
        let mut clip = Clip::audio(ClipId(1), "c", SourceId(1), 0, 0, 1_000_000);
        clip.gain_env = l.line.clone();
        10f64.powf(f64::from(l.db + clip.env_db_at(rel)) / 20.0)
    }
    fn near(got: f64, want: f64) -> bool {
        (20.0 * (got / want).log10()).abs() < 0.3
    }

    #[test]
    fn a_ramp_out_of_the_range_keeps_its_corner() {
        let loud = level(1.0, 0, true, &[(0, 0.0), (48_000, 1e8)], 48_000);
        assert!((20.0 * plays(&loud, 24_000).log10() - 36.0).abs() < 0.2, "halfway: {}", plays(&loud, 24_000));
        let short = level(1.0, 0, true, &[(0, 0.0), (4, 200.0)], 4);
        for (rel, want) in [(1, 50.0), (2, 63.1), (3, 63.1)] {
            assert!(near(plays(&short, rel), want), "at {rel}: {}", plays(&short, rel));
        }
        let down = level(1.0, 0, true, &[(0, 200.0), (4, 0.0)], 4);
        for (rel, want) in [(1, 63.1), (2, 63.1), (3, 50.0)] {
            assert!(near(plays(&down, rel), want), "down at {rel}: {}", plays(&down, rel));
        }
    }

    #[test]
    fn a_straight_line_in_amplitude_plays_as_one() {
        let l = level(0.5, 0, true, &[(0, 0.0), (48_000, 1.0)], 48_000);
        for rel in [1_000, 6_000, 24_000, 47_000] {
            assert!(near(plays(&l, rel), 0.5 * rel as f64 / 48_000.0), "at {rel}: {}", plays(&l, rel));
        }
        assert!(plays(&l, 0) < 1e-6, "it starts from silence");
    }

    #[test]
    fn a_part_of_a_line_starts_where_the_edit_does() {
        let l = level(1.0, 12_000, true, &[(0, 0.1), (48_000, 0.9)], 12_000);
        assert!(near(plays(&l, 0), 0.3) && near(plays(&l, 12_000), 0.5), "{:?}", l.line);
        assert!(l.line.iter().all(|p| (0..=12_000).contains(&p.0)), "{:?}", l.line);
    }

    #[test]
    fn held_points_step() {
        let l = level(1.0, 0, false, &[(0, 1.0), (1_000, 0.5), (2_000, 0.25)], 3_000);
        for (rel, want) in [(0, 1.0), (998, 1.0), (1_000, 0.5), (1_998, 0.5), (2_000, 0.25), (3_000, 0.25)] {
            assert!(near(plays(&l, rel), want), "at {rel}: {}", plays(&l, rel));
        }
        assert!(l.line.is_sorted_by(|a, b| a.0 < b.0), "one level at each sample: {:?}", l.line);
    }

    #[test]
    fn points_the_line_already_passes_are_left_out() {
        let dense: Vec<_> = (0..=1_000).map(|i| (i * 48, 10f64.powf(-0.006 * i as f64 / 20.0))).collect();
        let l = level(1.0, 0, true, &dense, 48_000);
        assert!(l.line.len() < 20, "{} points", l.line.len());
        assert!(dense.iter().all(|&(t, g)| near(plays(&l, t), g)));
    }

    #[test]
    fn a_line_with_too_many_points_is_simplified_or_bypassed() {
        // 10,000 points that wander by half a decibel, then 10,000 that jump by 6 dB.
        let wander = |db: f64| (0..10_000).map(|i| (i * 48, 10f64.powf(if i % 2 == 0 { 0.0 } else { -db } / 20.0))).collect::<Vec<_>>();
        let l = level(1.0, 0, true, &wander(0.5), 480_000);
        assert_eq!(l.kept, Kept::Coarse);
        assert!(l.line.len() < MAX_POINTS && plays(&l, 240_000) > 0.85, "{} points", l.line.len());
        let l = level(0.5, 0, true, &wander(6.0), 480_000);
        assert_eq!((l.kept, l.line.len()), (Kept::Bypassed, 0));
        assert!(near(plays(&l, 0), 0.5), "the static gain stays");
    }

    #[test]
    fn a_static_gain_can_lift_a_line_into_the_range() {
        let l = level(1e8, 0, true, &[(0, 1e-9), (48_000, 1e-8)], 48_000);
        for (rel, want) in [(0, 0.1), (24_000, 0.55), (48_000, 1.0)] {
            assert!(near(plays(&l, rel), want), "at {rel}: {}", plays(&l, rel));
        }
        assert!(!l.limited, "no level it plays is outside the range");
    }

    #[test]
    fn a_line_holds_the_top_of_the_range_until_it_comes_back_inside() {
        // It falls from 200 through the top of the range, 63.1, to 0.
        let l = level(1.0, 0, true, &[(0, 200.0), (48_000, 0.0)], 48_000);
        for (rel, want) in [(0, 63.1), (30_000, 63.1), (36_000, 50.0), (47_000, 4.17)] {
            assert!(near(plays(&l, rel), want), "at {rel}: {}", plays(&l, rel));
        }
        assert!(l.limited);
    }

    #[test]
    fn a_short_ramp_from_silence_is_on_the_line_at_every_sample() {
        let l = level(1.0, 0, true, &[(0, 0.0), (4, 1.0)], 10);
        for (rel, want) in [(1, 0.25), (2, 0.5), (3, 0.75), (4, 1.0)] {
            assert!(near(plays(&l, rel), want), "at {rel}: {}", plays(&l, rel));
        }
        assert!(!l.limited);
    }

    #[test]
    fn enormous_gains_cost_no_more_than_the_range_they_are_held_to() {
        let points: Vec<_> = (0..1_000).map(|i| (at(i * 48), if i % 2 == 0 { 1e100 } else { 1e300 })).collect();
        let line = Line { begins: Tick::ZERO, linear: true, points: &points };
        let mut levels = Levels::default();
        let l = levels.level(1.0, Some(&line), at(48_000), 48_000, RATE).unwrap();
        assert!(l.limited && l.line.is_empty() && l.db == MAX_DB as f32);
        let quiet = levels.work;
        assert!(quiet < 2_000, "{quiet}");
        // Swings inside the range count as they are drawn.
        let points: Vec<_> = (0..1_000).map(|i| (at(i * 48), if i % 2 == 0 { 0.0 } else { 1.0 })).collect();
        levels.level(1.0, Some(&Line { begins: Tick::ZERO, linear: true, points: &points }), at(48_000), 48_000, RATE).unwrap();
        assert!(levels.work > quiet + 3_000, "{}", levels.work);
    }

    #[test]
    fn a_bypassed_line_still_says_when_its_static_gain_is_limited() {
        let jumps: Vec<_> = (0..10_000).map(|i| (i * 48, if i % 2 == 0 { 0.001 } else { 0.002 })).collect();
        for (gain, limited) in [(100.0, true), (0.5, false)] {
            let l = level(gain, 0, true, &jumps, 480_000);
            assert_eq!((l.kept, l.limited), (Kept::Bypassed, limited), "{gain}");
        }
    }

    #[test]
    fn a_flat_line_is_a_static_gain_and_impossible_gains_are_not_used() {
        let l = level(0.5, 0, true, &[(0, 0.5), (100, 0.5)], 200);
        assert!(l.line.is_empty() && near(plays(&l, 0), 0.25) && !l.limited);
        assert!(level(1.0, 0, true, &[(0, 1.0), (100, 1e6)], 200).limited);
        for bad in [f64::NAN, f64::INFINITY, -1.0] {
            let points = [(Tick::ZERO, bad), (at(10), 1.0)];
            let line = Line { begins: Tick::ZERO, linear: true, points: &points };
            let l = Levels::default().level(0.5, Some(&line), at(10), 10, RATE).unwrap();
            assert!(l.kept == Kept::Bypassed && l.line.is_empty() && near(plays(&l, 0), 0.5), "only the line is left out");
            assert!(Levels::default().level(bad, None, at(10), 10, RATE).is_err());
        }
    }
}
