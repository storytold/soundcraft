//! Feel: small random differences, and grooves, which place every sixteenth of a bar a little early or late and make it a
//! little louder or softer.

use crate::{Note, XorShift};
use craft_midi::PPQ;

/// The sixteenths a groove describes: a bar of 4/4.
pub const GROOVE_STEPS: usize = 16;
const STEP: i64 = PPQ as i64 / 4;

/// How much [`humanize`] may change a note, each way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Humanize {
    pub ticks: i64,
    pub velocity: u8,
    /// Per cent of the note's length.
    pub length: u8,
}

/// Moves, accents and stretches each note at random, up to what `by` allows. Same seed, same result.
pub fn humanize(notes: &mut [Note], by: Humanize, seed: u64) {
    let mut rng = XorShift::new(seed);
    // The sum of two draws falls near the middle more often than at the ends, as playing does.
    let mut draw = || (rng.next_signed() + rng.next_signed()) / 2.0;
    for n in notes {
        let (time, loud, long) = (draw(), draw(), draw());
        n.start = n.start.saturating_add((time * by.ticks as f64).round() as i64).max(0);
        n.velocity = (f64::from(n.velocity) + loud * f64::from(by.velocity)).round().clamp(1.0, 127.0) as u8;
        n.length = ((n.length as f64) * (1.0 + long * f64::from(by.length.min(90)) / 100.0)).round().max(1.0) as i64;
    }
}

/// Where each sixteenth of a bar goes, in ticks off the grid, and how loud it is against the others (1: the same).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Groove {
    pub offset: [i64; GROOVE_STEPS],
    pub accent: [f64; GROOVE_STEPS],
}

/// A ready-made groove: its id and English name.
pub const GROOVES: [(&str, &str); 9] = [
    ("swing8_light", "Swing 1/8 Light (55 %)"),
    ("swing8", "Swing 1/8 (60 %)"),
    ("swing8_triplet", "Swing 1/8 Triplet (66 %)"),
    ("swing16_light", "Swing 1/16 Light (54 %)"),
    ("swing16", "Swing 1/16 (58 %)"),
    ("swing16_hard", "Swing 1/16 Hard (63 %)"),
    ("laid_back", "Laid Back"),
    ("pushed", "Pushed"),
    ("accents", "Accents Only"),
];

impl Default for Groove {
    fn default() -> Self {
        Self { offset: [0; GROOVE_STEPS], accent: [1.0; GROOVE_STEPS] }
    }
}

impl Groove {
    pub fn of(id: &str) -> Option<Self> {
        let accents = [1.12, 0.86, 0.95, 0.86, 1.04, 0.86, 0.95, 0.88, 1.08, 0.86, 0.95, 0.86, 1.04, 0.86, 0.96, 0.9];
        let swing = |percent: f64, of: usize| {
            // `of` steps make the first half of a pair, which takes `percent` of the pair instead of half.
            let mut g = Self { accent: accents, ..Self::default() };
            let (half, pair) = (of as f64 * STEP as f64, of * 2);
            for (i, o) in g.offset.iter_mut().enumerate() {
                let at = (i % pair) as f64 * STEP as f64;
                let long = half * percent / 50.0;
                let to = if at <= half { at * long / half } else { long + (at - half) * (2.0 * half - long) / half };
                *o = (to - at).round() as i64;
            }
            g
        };
        Some(match id {
            "swing8_light" => swing(55.0, 2),
            "swing8" => swing(60.0, 2),
            "swing8_triplet" => swing(66.7, 2),
            "swing16_light" => swing(54.0, 1),
            "swing16" => swing(58.0, 1),
            "swing16_hard" => swing(63.0, 1),
            "laid_back" => Self { offset: std::array::from_fn(|i| if i % 4 == 0 { if i % 8 == 4 { 22 } else { 4 } } else { 16 }), accent: accents },
            "pushed" => Self { offset: std::array::from_fn(|i| if i % 8 == 0 { 0 } else { -14 }), accent: accents },
            "accents" => Self { accent: accents, ..Self::default() },
            _ => return None,
        })
    }

    /// The groove `notes` are played with, `at` giving each one's ticks since its bar began: the usual place and loudness of
    /// every sixteenth that has notes. `None` without any.
    pub fn from_notes(notes: &[Note], at: impl Fn(&Note) -> i64) -> Option<Self> {
        let mut sums = [(0i64, 0u64, 0i64); GROOVE_STEPS];
        for n in notes {
            let t = at(n);
            let line = t.saturating_add(STEP / 2).div_euclid(STEP);
            if let Some(s) = sums.get_mut(line.rem_euclid(GROOVE_STEPS as i64) as usize) {
                *s = (s.0 + (t - line * STEP), s.1 + u64::from(n.velocity), s.2 + 1);
            }
        }
        let count: i64 = sums.iter().map(|s| s.2).sum();
        if count == 0 {
            return None;
        }
        let mean = sums.iter().map(|s| s.1).sum::<u64>() as f64 / count as f64;
        let mut g = Self::default();
        for ((o, a), s) in g.offset.iter_mut().zip(&mut g.accent).zip(&sums).filter(|(_, s)| s.2 > 0) {
            *o = (s.0 as f64 / s.2 as f64).round() as i64;
            *a = (s.1 as f64 / s.2 as f64 / mean.max(1.0)).clamp(0.25, 4.0);
        }
        Some(g)
    }

    /// Where a note `t` ticks into its bar belongs, and the accent there. A note already played with this groove finds the
    /// place it has, so applying it twice changes nothing more.
    fn place(&self, t: i64) -> (i64, f64) {
        let near = t.div_euclid(STEP);
        let step = |line: i64| line.rem_euclid(GROOVE_STEPS as i64) as usize;
        (near - 1..=near + 2)
            .map(|line| {
                let grid = line * STEP;
                let to = grid + self.offset.get(step(line)).copied().unwrap_or(0);
                ((t - grid).abs().min((t - to).abs()), to, self.accent.get(step(line)).copied().unwrap_or(1.0))
            })
            .min_by_key(|x| x.0)
            .map_or((t, 1.0), |x| (x.1, x.2))
    }

    /// Plays `notes` with the groove: `timing` and `accents`, 0 to 1, say how much of each. `at` gives a note's ticks since
    /// its bar began. The accents are around
    /// the notes' mean velocity.
    pub fn apply(&self, notes: &mut [Note], timing: f64, accents: f64, at: impl Fn(&Note) -> i64) {
        let mean = notes.iter().map(|n| f64::from(n.velocity)).sum::<f64>() / notes.len().max(1) as f64;
        for n in notes {
            let t = at(n);
            let (to, accent) = self.place(t);
            n.start = n.start.saturating_add(((to - t) as f64 * timing.clamp(0.0, 1.0)).round() as i64).max(0);
            let wanted = mean * accent;
            let v = f64::from(n.velocity);
            n.velocity = (v + (wanted - v) * accents.clamp(0.0, 1.0)).round().clamp(1.0, 127.0) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notes(starts: &[i64]) -> Vec<Note> {
        starts.iter().map(|s| Note { pitch: 60, velocity: 90, release_velocity: 64, channel: 0, start: *s, length: 120 }).collect()
    }

    #[test]
    fn a_groove_applied_twice_is_applied_once() {
        for (id, _) in GROOVES {
            let g = Groove::of(id).unwrap();
            let mut once = notes(&(0..32).map(|i| i * STEP).collect::<Vec<_>>());
            g.apply(&mut once, 1.0, 0.0, |n| n.start);
            assert!(once.is_sorted_by_key(|n| n.start), "{id} keeps the order");
            let mut twice = once.clone();
            g.apply(&mut twice, 1.0, 0.0, |n| n.start);
            assert_eq!(once, twice, "{id}");
        }
        let mut eighths = notes(&[0, 480, 960, 1440]);
        Groove::of("swing8_triplet").unwrap().apply(&mut eighths, 1.0, 0.0, |n| n.start);
        assert_eq!(eighths.iter().map(|n| n.start).collect::<Vec<_>>(), [0, 640, 960, 1600]);
    }

    #[test]
    fn a_groove_taken_from_notes_gives_them_to_others() {
        let mut played = notes(&[5, 500, 965, 1460]);
        played[0].velocity = 120;
        let g = Groove::from_notes(&played, |n| n.start).unwrap();
        let mut straight = notes(&[0, 480, 960, 1440]);
        g.apply(&mut straight, 1.0, 1.0, |n| n.start);
        assert_eq!(straight.iter().map(|n| n.start).collect::<Vec<_>>(), [5, 500, 965, 1460]);
        assert!(straight[0].velocity > straight[1].velocity);
        let mut half = notes(&[480]);
        g.apply(&mut half, 0.5, 0.0, |n| n.start);
        assert_eq!((half[0].start, half[0].velocity), (490, 90));
        assert_eq!(Groove::from_notes(&[], |n| n.start), None);
    }

    #[test]
    fn humanize_stays_within_its_limits_and_repeats_for_a_seed() {
        let by = Humanize { ticks: 20, velocity: 10, length: 10 };
        let straight = notes(&[1000; 500]);
        let mut a = straight.clone();
        humanize(&mut a, by, 7);
        assert!(a.iter().all(|n| (980..=1020).contains(&n.start) && (80..=100).contains(&n.velocity) && (108..=132).contains(&n.length)));
        assert!(a.iter().any(|n| n.start != 1000) && a.iter().any(|n| n.velocity != 90));
        let mut b = straight.clone();
        humanize(&mut b, by, 7);
        assert_eq!(a, b);
        humanize(&mut b, by, 8);
        assert_ne!(a, b);
    }
}
