//! Filling what is selected with what is around it: a cough, a click, a string noise or a whistle goes, and the music goes
//! on through its place.

use super::{Bin, Frames, Piece, Selection, finite, frames_of, size_for, touched};

/// Where the sound that fills a place comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Fill {
    /// Fill before and after what is short, from the frequencies beside what is long.
    #[default]
    Auto,
    /// Before and after.
    Time,
    /// The frequencies above and below.
    Frequencies,
}

/// Longer places than this, in seconds, are filled from the frequencies beside them unless asked otherwise.
const SHORT: f64 = 0.6;
/// What goes on for longer than this can't be guessed from before and after.
const LONGEST: f64 = 4.0;
/// Windows, or bins, taken for the level beside a place.
const BESIDE: usize = 4;

/// What to add to a sound to repair what is selected.
pub fn repair(channels: &[Vec<f32>], rate: u32, selection: &Selection, from: Fill) -> Piece {
    let Some((begin, end)) = selection.extent().filter(|_| !selection.inverted) else { return Piece::default() };
    let long = end - begin;
    let in_time = match from {
        Fill::Auto => long <= SHORT,
        Fill::Time => long <= LONGEST,
        Fill::Frequencies => false,
    };
    let (len, hz) = (frames_of(channels), f64::from(rate));
    let size = if in_time { ((long * hz) as usize).clamp(1024, 4096).next_power_of_two() } else { size_for(selection, hz).max(1024) };
    let f = Frames::new(size);
    let Some(on) = touched(&f, selection, hz, len) else { return Piece::default() };
    let job = Job { f, selection, rate: hz, len, on };
    if in_time { job.by_time((begin, end), channels) } else { job.by_frequencies(channels) }
}

struct Job<'a> {
    f: Frames,
    selection: &'a Selection,
    rate: f64,
    len: usize,
    /// The first and last window that touch what is selected.
    on: (i64, i64),
}

/// How much of a cell was selected, and what it holds.
type Row = (Vec<f32>, Vec<Bin>);

impl Job<'_> {
    fn weights(&self, m: i64) -> Vec<f32> {
        let mut w = vec![0.0; self.f.size / 2 + 1];
        let hop = self.f.hop as f64 / self.rate;
        self.selection.weights(m as f64 * hop, hop, self.rate / self.f.size as f64, &mut w);
        w
    }

    fn spectrum(&self, channel: &[f32], m: i64) -> Vec<Bin> {
        let mut bin = vec![Bin::default(); self.f.size];
        let sample = |i: i64| Bin::new(usize::try_from(i).ok().filter(|i| *i < self.len).map_or(0.0, |i| finite(channel[i])), 0.0);
        self.f.analyse(m * self.f.hop as i64, &mut bin, sample);
        bin.truncate(self.f.size / 2 + 1);
        bin
    }

    /// The piece that changes when windows `first` to `last` do.
    fn piece(&self, channels: usize, first: i64, last: i64) -> Piece {
        let hop = self.f.hop as i64;
        let start = (self.f.begin(first * hop).max(0) as usize).min(self.len);
        let end = ((self.f.begin(last * hop) + self.f.size as i64).max(0) as usize).min(self.len);
        Piece { start, channels: vec![vec![0.0; end.saturating_sub(start)]; channels] }
    }

    /// Adds the sound of the change of half a spectrum around window `m`.
    fn add(&self, piece: &mut [f32], start: usize, m: i64, change: &[Bin]) {
        let size = self.f.size;
        let mut bin = vec![Bin::default(); size];
        for (k, c) in change.iter().enumerate() {
            bin[k] = *c;
            if k > 0 && k < size / 2 {
                bin[size - k] = c.conj();
            }
        }
        self.f.sound(&mut bin);
        let begin = self.f.begin(m * self.f.hop as i64) - start as i64;
        for (i, b) in bin.iter().enumerate() {
            if let Some(x) = usize::try_from(begin + i as i64).ok().and_then(|i| piece.get_mut(i)) {
                *x += b.re;
            }
        }
    }

    /// Each place gets the level of the frequencies beside it and keeps its own movement.
    fn by_frequencies(&self, channels: &[Vec<f32>]) -> Piece {
        let (first, last) = self.on;
        let mut piece = self.piece(channels.len(), first, last);
        for m in first..=last {
            let w = self.weights(m);
            for (c, channel) in channels.iter().enumerate() {
                let bins = self.spectrum(channel, m);
                let mut change = vec![Bin::default(); bins.len()];
                for (low, high) in places(&w) {
                    level_out(&bins, &w, (low, high), &mut change);
                }
                self.add(&mut piece.channels[c], piece.start, m, &change);
            }
        }
        piece
    }

    /// The tones before and after go on through each place and meet in it.
    fn by_time(&self, (begin, end): (f64, f64), channels: &[Vec<f32>]) -> Piece {
        // What is selected is heard in every window over it: two more on both sides.
        const SPREAD: i64 = 2;
        let (first, last) = (self.on.0 - SPREAD, self.on.1 + SPREAD);
        let beside = BESIDE as i64;
        let mut piece = self.piece(channels.len(), first, last);
        let own: Vec<Vec<f32>> = (self.on.0..=self.on.1).map(|m| self.weights(m)).collect();
        let spread = |m: i64| -> Vec<f32> {
            let near = (m - SPREAD..=m + SPREAD).filter_map(|m| usize::try_from(m - self.on.0).ok().and_then(|i| own.get(i)));
            near.fold(vec![0.0; self.f.size / 2 + 1], |mut all, w| {
                all.iter_mut().zip(w).for_each(|(a, w)| *a = a.max(*w));
                all
            })
        };
        let weights: Vec<Vec<f32>> = (first - beside..=last + beside).map(spread).collect();
        for (c, channel) in channels.iter().enumerate() {
            let rows: Vec<Row> = (first - beside..).zip(&weights).map(|(m, w)| (w.clone(), self.spectrum(channel, m))).collect();
            let inside = |m: i64| (0..=self.len as i64).contains(&(m * self.f.hop as i64));
            let known: Vec<bool> = (first - beside..=last + beside).map(inside).collect();
            let mut change = vec![vec![Bin::default(); self.f.size / 2 + 1]; rows.len()];
            for k in 0..=self.f.size / 2 {
                go_on(&rows, &known, k, &mut change);
            }
            for (m, change) in (first - beside..).zip(&change) {
                self.add(&mut piece.channels[c], piece.start, m, change);
            }
            self.only_there((begin, end), piece.start, &mut piece.channels[c]);
        }
        piece
    }

    /// Fades the change out right beside the selected time: the windows are longer than that.
    fn only_there(&self, (begin, end): (f64, f64), start: usize, change: &mut [f32]) {
        let fade = (self.f.size / 8) as f64;
        let (begin, end) = (begin * self.rate, end * self.rate);
        for (i, x) in change.iter_mut().enumerate() {
            let at = (start + i) as f64;
            let outside = (begin - at).max(at - end).max(0.0) / fade;
            *x *= (0.5 + 0.5 * (outside.min(1.0) * std::f64::consts::PI).cos()) as f32;
        }
    }
}

/// The runs of bins of which some is selected: the first, and the one after the last.
fn places(w: &[f32]) -> Vec<(usize, usize)> {
    let mut found: Vec<(usize, usize)> = Vec::new();
    for k in w.iter().enumerate().filter(|(_, w)| **w > 0.0).map(|(k, _)| k) {
        match found.last_mut() {
            Some(last) if last.1 == k => last.1 = k + 1,
            _ => found.push((k, k + 1)),
        }
    }
    found
}

/// The change that gives the bins from `low` to `high` the level of those beside them.
fn level_out(bins: &[Bin], w: &[f32], (low, high): (usize, usize), change: &mut [Bin]) {
    // Past the bins a tone at the edge spreads to.
    let level = |range: std::ops::Range<usize>| {
        let free: Vec<f32> = range.filter(|k| w.get(*k) == Some(&0.0)).map(|k| bins[k].norm_sqr()).collect();
        (!free.is_empty()).then(|| (free.iter().sum::<f32>() / free.len() as f32).max(1e-20).ln() / 2.0)
    };
    let below = level(low.saturating_sub(BESIDE + 1)..low.saturating_sub(1));
    let above = level(high + 1..(high + 1 + BESIDE).min(bins.len()));
    let (Some(from), Some(to)) = (below.or(above), above.or(below)) else { return };
    for k in low..high {
        let part = (k - low) as f32 + 0.5;
        let target = (from + (to - from) * part / (high - low) as f32).exp();
        // Never more than 12 dB louder than it was: there may be nothing to raise but noise.
        let factor = (target / bins[k].norm().max(1e-20)).min(4.0);
        change[k] = bins[k] * (factor - 1.0) * w[k];
    }
}

/// One side of a place in bin `k`: its level, its phase and how that turns from window to window, if it does so evenly.
struct Side {
    level: f32,
    phase: f32,
    turn: Option<f32>,
}

fn side(rows: &[Row], known: &[bool], k: usize, near: usize, step: isize) -> Option<Side> {
    let at = |n: usize| near.checked_add_signed(step * n as isize).filter(|i| known.get(*i) == Some(&true)).and_then(|i| rows.get(i));
    let free = |n: usize| at(n).filter(|(w, _)| w[k] == 0.0).map(|(_, bins)| bins[k]);
    let first = free(0)?;
    let all: Vec<f32> = (0..BESIDE).map_while(free).map(|b| b.norm_sqr()).collect();
    let level = (all.iter().sum::<f32>() / all.len() as f32).sqrt();
    let turn = free(1).map(|second| (first * second.conj()).arg());
    let before = free(1).zip(free(2)).map(|(b, c)| (b * c.conj()).arg());
    let even = turn.zip(before).filter(|(a, b)| wrap(a - b).abs() < 0.6).map(|(a, _)| a);
    Some(Side { level, phase: first.arg(), turn: even })
}

fn wrap(x: f32) -> f32 {
    x - std::f32::consts::TAU * (x / std::f32::consts::TAU).round()
}

/// The change that has bin `k` go on through each place it is selected in.
fn go_on(rows: &[Row], known: &[bool], k: usize, change: &mut [Vec<Bin>]) {
    let on: Vec<f32> = rows.iter().map(|(w, _)| w[k]).collect();
    for (low, high) in places(&on) {
        let before = low.checked_sub(1).and_then(|near| side(rows, known, k, near, -1));
        let after = side(rows, known, k, high, 1);
        let Some(level) = before.as_ref().or(after.as_ref()).map(|s| s.level) else { continue };
        let (from, to) = (before.as_ref().map_or(level, |s| s.level), after.as_ref().map_or(level, |s| s.level));
        let (from, to) = (from.max(1e-10), to.max(1e-10));
        let whole = (high - low + 1) as f32;
        for i in low..high {
            let own = rows[i].1[k];
            let done = (i - low + 1) as f32;
            let part = done / whole;
            let target = from * (to / from).powf(part);
            let led = |s: &Option<Side>, windows: f32| {
                let s = s.as_ref()?;
                s.turn.map(|turn| Bin::from_polar(s.level, s.phase + turn * windows))
            };
            let mix = match (led(&before, done), led(&after, whole - done)) {
                (None, None) => own,
                (a, b) => a.unwrap_or_default() * (1.0 - part) + b.unwrap_or_default() * part,
            };
            let new = if mix.norm() > 1e-12 { mix * (target / mix.norm()) } else { Bin::default() };
            change[i][k] = (new - own) * on[i];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{RATE, apart, plus, square, tone};
    use super::*;

    fn noise(len: usize, level: f32) -> Vec<f32> {
        let mut x = 12_345_u32;
        let mut next = || {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 8) as f32 / 8_388_608.0 - 1.0
        };
        (0..len).map(|_| next() * level).collect()
    }

    #[test]
    fn a_knock_goes_and_the_chord_goes_on_through_its_place() {
        let chord = plus(&plus(&tone(220.0, 0.2, 96_000), &tone(277.2, 0.2, 96_000)), &tone(1108.7, 0.1, 96_000));
        let mut knock = noise(96_000, 0.5);
        knock[..48_000].fill(0.0);
        knock[50_000..].fill(0.0);
        let sound = plus(&chord, &knock);
        let selection = square((1.0, 2000.0 / 48_000.0 + 1.0), (0.0, 24_000.0));
        let change = repair(std::slice::from_ref(&sound), RATE, &selection, Fill::Auto);
        let mut done = vec![sound.clone()];
        change.add_to(&mut done, 1.0);
        let (was, now) = (apart(&sound, &chord, 48_000, 50_000), apart(&done[0], &chord, 48_000, 50_000));
        assert!(now < was - 20.0, "{was} dB before, {now} after");
        assert_eq!(done[0][..46_000], sound[..46_000]);
        assert_eq!(done[0][52_000..], sound[52_000..]);
    }

    #[test]
    fn a_long_whistle_sinks_into_the_noise_around_it() {
        let hiss = noise(144_000, 0.05);
        let sound = plus(&hiss, &tone(4000.0, 0.3, 144_000));
        let selection = square((0.0, 3.0), (3900.0, 4100.0));
        let change = repair(std::slice::from_ref(&sound), RATE, &selection, Fill::Auto);
        let mut done = vec![sound.clone()];
        change.add_to(&mut done, 1.0);
        let (was, now) = (apart(&sound, &hiss, 20_000, 120_000), apart(&done[0], &hiss, 20_000, 120_000));
        assert!(was > -15.0 && now < -45.0, "{was} dB before, {now} after");
        // It is not a hole either: about as loud there as the noise beside it.
        let band = |x: &[f32], hz| {
            let part = super::super::part(&[x.to_vec()], RATE, &square((0.5, 2.5), hz));
            apart(&part.channels[0], &vec![0.0; part.len()], 10_000, 80_000)
        };
        let (there, beside) = (band(&done[0], (3920.0, 4080.0)), band(&hiss, (3920.0, 4080.0)));
        assert!((there - beside).abs() < 4.0, "{there} dB there, {beside} beside it");
    }

    #[test]
    fn a_place_without_surroundings_or_with_only_one_side_is_no_trouble() {
        let sound = vec![tone(500.0, 0.3, 20_000)];
        let all = repair(&sound, RATE, &square((0.0, 1.0), (0.0, 24_000.0)), Fill::Frequencies);
        assert!(all.channels.iter().flatten().all(|x| *x == 0.0));
        for (from, to) in [(0.0, 0.05), (0.4, 0.4166)] {
            let change = repair(&sound, RATE, &square((from, to), (0.0, 24_000.0)), Fill::Time);
            assert!(change.channels.iter().flatten().all(|x| x.is_finite() && x.abs() < 2.0));
        }
        assert!(repair(&[], RATE, &square((0.0, 1.0), (0.0, 100.0)), Fill::Auto).is_empty());
    }
}
