//! An edit's level: its static gain, and its gain line as the session keeps one
//! ([`soundcraft_interchange::level`] draws it).
use super::samples;
use crate::{Result, aaf::bad};
use craft_aaf::time::Tick;
pub(super) use soundcraft_interchange::level::{COARSE_DB, MAX_DB, MIN_DB};
use soundcraft_interchange::level::{decibels, draw_bounded};
use std::collections::HashMap;

/// One allowance per preview or import, in point visits and subdivision attempts.
/// Budget for 60 tracks of 20-second clips over 20 minutes at 30 fps with small frame-by-frame gain moves.
/// This bounds conversion work across tracks, not elapsed time or decoded audio.
const MAX_WORK: usize = 36_000_000;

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

/// One request in file order. Skipping tracks at import can only leave more work available.
#[derive(Default)]
pub(super) struct Levels {
    /// By where the line's points are. `None` has an impossible gain.
    lines: HashMap<*const (Tick, f64), Option<Vec<(i64, f64)>>>,
    work: usize,
    track_start: usize,
    pub(super) preview_incomplete: bool,
}

/// Copy and validate each point, and allow a sorting pass per binary level.
fn preparation(n: usize) -> usize {
    n.saturating_mul(2 + (usize::BITS - n.saturating_sub(1).leading_zeros()) as usize)
}

// Refuse the track instead of silently changing its mix. Static gains need no budget.
fn charge(work: &mut usize, cost: usize, track_start: usize, preview_incomplete: &mut bool) -> Result<()> {
    if cost > MAX_WORK.saturating_sub(*work) {
        *preview_incomplete = track_start > 0 && cost <= MAX_WORK.saturating_sub(work.saturating_sub(track_start));
        return Err(bad(if *preview_incomplete {
            "too much clip gain work in this request. A smaller selection may fit"
        } else {
            "this track alone exceeds the clip gain work limit"
        }));
    }
    *work += cost;
    Ok(())
}

impl Levels {
    /// Only edits on this track share the sorted copies. Drop them but keep the
    /// work spent, including work on tracks later refused for other reasons.
    pub(super) fn begin_track(&mut self) {
        self.lines = HashMap::new();
        self.track_start = self.work;
        self.preview_incomplete = false;
    }

    /// The level of an edit with these gains. It is `exact` long, or `len` samples at `rate`.
    pub(super) fn level(&mut self, gain: f64, line: Option<&Line>, exact: Tick, len: i64, rate: u32) -> Result<Level> {
        if !possible(gain) {
            return Err(bad("invalid clip gain"));
        }
        let mut level = Level { muted: gain == 0.0, db: 0.0, line: Vec::new(), kept: Kept::Whole, limited: false };
        if level.muted {
            return Ok(level);
        }
        let fixed = |level: Level, kept| {
            let (db, limited) = decibels(gain);
            Level { db: db as f32, limited, kept, ..level }
        };
        let Some(line) = line.filter(|l| !l.points.is_empty()) else {
            return Ok(fixed(level, Kept::Whole));
        };
        let points = match self.lines.entry(line.points.as_ptr()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                charge(&mut self.work, preparation(line.points.len()), self.track_start, &mut self.preview_incomplete)?;
                let mut points: Vec<_> = line.points.iter().map(|(t, g)| (t.0, *g)).collect();
                points.sort_by_key(|p| p.0);
                entry.insert(points.iter().all(|p| possible(p.1)).then_some(points))
            }
        };
        let Some(points) = points else {
            return Ok(fixed(level, Kept::Bypassed));
        };
        let (begins, ends) = (line.begins.0, line.begins.0.saturating_add(exact.0));
        let first = points.partition_point(|p| p.0 <= begins);
        let last = points.partition_point(|p| p.0 < ends).max(first);
        let inside = points.get(first..last).unwrap_or_default();
        let starts = (0, between(points, first, begins, line.linear) * gain);
        let stops = (len, between(points, last, ends, line.linear) * gain);
        let inside = inside.iter().map(|(t, g)| (samples(Tick(t.saturating_sub(begins)), rate).clamp(0, len), *g * gain));
        let mut drawing = 0;
        let drawn = draw_bounded(std::iter::once(starts).chain(inside).chain([stops]), line.linear, &mut drawing, MAX_WORK.saturating_sub(self.work));
        // Drawing already ran, unlike the two reservations. Never refund those visits.
        let result = charge(&mut self.work, drawing, self.track_start, &mut self.preview_incomplete);
        if result.is_err() {
            self.work = MAX_WORK;
        }
        result?;
        // Without a line only the static gain counts.
        let Some(drawn) = drawn else { return Ok(fixed(level, Kept::Bypassed)) };
        level.kept = if drawn.coarse { Kept::Coarse } else { Kept::Whole };
        level.limited = drawn.limited;
        // A line that never moves is a static gain.
        let flat = drawn.line.first().map(|p| p.1).filter(|at| drawn.line.iter().all(|p| (p.1 - at).abs() < 1e-6));
        if let Some(flat) = flat {
            level.db = flat as f32;
        } else {
            charge(&mut self.work, drawn.line.len(), self.track_start, &mut self.preview_incomplete)?;
            level.line = drawn.line.into_iter().map(|(at, db)| (at, db as f32)).collect();
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_interchange::level::MAX_POINTS;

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
    fn a_dense_reel_fits_in_one_request() {
        for fps in [25, 30] {
            for seconds in [4, 20] {
                let len = seconds * i64::from(RATE);
                let points: Vec<_> = (0..seconds * fps).map(|i| (Tick::from_units(i, fps), if i % 2 == 0 { 1.0 } else { 0.8 })).collect();
                // Each clip owns a distinct line. Keep them alive for the track's cache.
                let lines = vec![points; (1200 / seconds) as usize];
                let check_track = |levels: &mut Levels| {
                    levels.begin_track();
                    for points in &lines {
                        let line = Line { begins: Tick::ZERO, linear: true, points };
                        let level = levels.level(1.0, Some(&line), at(len), len, RATE).unwrap();
                        assert!(!level.line.is_empty());
                    }
                };
                let mut levels = Levels::default();
                check_track(&mut levels);
                // Exercise the last track with 59 identical tracks already charged.
                levels.work *= 59;
                check_track(&mut levels);
            }
        }
    }

    #[test]
    fn rejected_preparation_leaves_room_for_a_smaller_line() {
        let mut work = 0;
        let mut preview_incomplete = false;
        assert!(charge(&mut work, preparation(2_000_000), 0, &mut preview_incomplete).is_err());
        assert!(!preview_incomplete);
        assert_eq!(work, 0);
        charge(&mut work, preparation(2), 0, &mut preview_incomplete).unwrap();
        assert_eq!(work, preparation(2));
        assert!(charge(&mut work, MAX_WORK, preparation(2), &mut preview_incomplete).is_err());
        assert!(preview_incomplete);
        assert_eq!(work, preparation(2));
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
    fn any_number_of_points_at_one_sample_is_one_step() {
        let jumps = (0..2 * MAX_POINTS).map(|i| (1_000, if i % 2 == 0 { 0.1 } else { 0.9 }));
        let points: Vec<_> = [(0, 1.0), (1_000, 1.0)].into_iter().chain(jumps).chain([(1_000, 0.25), (2_000, 0.25)]).collect();
        let l = level(1.0, 0, true, &points, 2_000);
        for (rel, want) in [(998, 1.0), (1_000, 0.25), (2_000, 0.25)] {
            assert!(near(plays(&l, rel), want), "at {rel}: {}, {:?}", plays(&l, rel), l.kept);
        }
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
    fn a_short_ramp_spends_even_the_subdivisions_that_round_to_the_same_sample() {
        let points = [(Tick::ZERO, 0.0), (at(2), 1.0)];
        let line = Line { begins: Tick::ZERO, linear: true, points: &points };
        let mut levels = Levels { work: MAX_WORK - preparation(points.len()) - 10, ..Default::default() };
        assert!(levels.level(1.0, Some(&line), at(2), 2, RATE).is_err());
        assert!(levels.level(0.5, None, at(2), 2, RATE).is_ok());
    }

    #[test]
    fn a_reused_line_is_prepared_once_but_even_the_last_edit_pays_for_its_output() {
        let points = [(Tick::ZERO, 1.0), (at(4), 0.5)];
        let line = Line { begins: Tick::ZERO, linear: false, points: &points };
        let mut levels = Levels::default();
        let first = levels.level(1.0, Some(&line), at(8), 8, RATE).unwrap();
        assert!(!first.line.is_empty());
        let cached = levels.work - preparation(points.len());
        levels.work = MAX_WORK - cached;
        assert_eq!(levels.level(1.0, Some(&line), at(8), 8, RATE).unwrap().line, first.line);
        assert_eq!(levels.work, MAX_WORK);
        levels.work = MAX_WORK - cached + 1;
        assert!(levels.level(1.0, Some(&line), at(8), 8, RATE).is_err());
    }

    #[test]
    fn enormous_gains_cost_no_more_than_the_range_they_are_held_to() {
        let points: Vec<_> = (0..1_000).map(|i| (at(i * 48), if i % 2 == 0 { 1e100 } else { 1e300 })).collect();
        let line = Line { begins: Tick::ZERO, linear: true, points: &points };
        let mut levels = Levels::default();
        let l = levels.level(1.0, Some(&line), at(48_000), 48_000, RATE).unwrap();
        assert!(l.limited && l.line.is_empty() && l.db == MAX_DB as f32);
        let quiet = levels.work - preparation(points.len());
        assert!(quiet < 2_000, "{quiet}");
        // Swings inside the range count as they are drawn.
        let before = levels.work;
        let points: Vec<_> = (0..1_000).map(|i| (at(i * 48), if i % 2 == 0 { 0.0 } else { 1.0 })).collect();
        levels.level(1.0, Some(&Line { begins: Tick::ZERO, linear: true, points: &points }), at(48_000), 48_000, RATE).unwrap();
        assert!(levels.work - before - preparation(points.len()) > 3_000, "{}", levels.work);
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
