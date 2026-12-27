//! Stretching a sound between points of it that are put elsewhere in time, its pitch kept: what is at a point, an attack
//! say, sounds there as it was recorded, and what lies between two points is stretched to fit.

use crate::offline::best_start;

/// A place in the sound, and where it goes, in samples.
pub type Point = (usize, usize);

/// How much of the sound after a point stays as it is, in seconds: an attack and its body.
const AFTER: f64 = 0.03;
/// The crossfade into what is before the next point, in seconds.
const INTO: f64 = 0.01;
/// The pieces that are laid over one another, and how far each may move to fit the one before it, in seconds.
const PIECE: f64 = 0.04;
const REACH: f64 = 0.012;

/// The sound as `points` place it. They are in order; the first and the last are the sound's ends. A stretch between two
/// points that is as long in `before`, an earlier result and its points, is taken from there.
pub fn warp(channels: &[Vec<f32>], rate: u32, points: &[Point], before: Option<(&[Vec<f32>], &[Point])>) -> Vec<Vec<f32>> {
    let rate = f64::from(rate.max(1));
    let pairs: Vec<(Point, Point)> = points.windows(2).map(|p| (p[0], p[1])).filter(|(a, b)| b.0 >= a.0 && b.1 > a.1).collect();
    let earlier = |a: Point, b: Point| {
        let (sound, points) = before?;
        let at = points.partition_point(|p| p.0 < a.0);
        let (from, to) = (points.get(at)?, points.get(at + 1)?);
        let same = from.0 == a.0 && to.0 == b.0 && to.1 >= from.1 && to.1 - from.1 == b.1 - a.1;
        let parts: Option<Vec<&[f32]>> = sound.iter().map(|c| c.get(from.1..to.1)).collect();
        parts.filter(|_| same)
    };
    let one = |(a, b): (Point, Point)| -> Vec<Vec<f32>> {
        if let Some(parts) = earlier(a, b) {
            return parts.into_iter().map(<[f32]>::to_vec).collect();
        }
        between(channels, rate, (a.0, b.0), b.1 - a.1)
    };
    let workers = std::thread::available_parallelism().map_or(1, usize::from).clamp(1, 8);
    let mut done: Vec<Vec<Vec<f32>>> = Vec::with_capacity(pairs.len());
    for group in pairs.chunks(workers) {
        let found: Vec<_> = std::thread::scope(|s| {
            let one = &one;
            let threads: Vec<_> = group.iter().map(|p| s.spawn(move || one(*p))).collect();
            threads.into_iter().map(|t| t.join().unwrap_or_default()).collect()
        });
        done.extend(found);
    }
    let len = points.last().map_or(0, |p| p.1);
    let mut out = vec![vec![0.0; len]; channels.len()];
    for ((a, _), parts) in pairs.iter().zip(done) {
        for (to, part) in out.iter_mut().zip(parts) {
            if let Some(to) = to.get_mut(a.1..a.1 + part.len()) {
                to.copy_from_slice(&part);
            }
        }
    }
    out
}

/// The sound from `from` to `to`, `len` samples long.
fn between(channels: &[Vec<f32>], rate: f64, (from, to): (usize, usize), len: usize) -> Vec<Vec<f32>> {
    let had = to - from;
    let read = |c: &Vec<f32>, at: i64| usize::try_from(at).ok().and_then(|i| c.get(i)).copied().unwrap_or(0.0);
    let as_it_is = |c: &Vec<f32>| (0..len).map(|i| read(c, (from + i) as i64)).collect::<Vec<f32>>();
    if had == len || had == 0 {
        return channels.iter().map(as_it_is).collect();
    }
    let samples = |seconds: f64| (seconds * rate) as usize;
    let head = samples(AFTER).min(had / 3).min(len / 3);
    let hop = (samples(PIECE) / 2).max(16);
    let reach = samples(REACH).max(8) as i64;
    let mix = channels.len().max(1) as f32;
    let guide = |at: i64| channels.iter().map(|c| read(c, at)).sum::<f32>() / mix;
    // The first piece is at its loudest where the head ends, and goes on from it.
    let first = from as i64 + head as i64 - hop as i64;
    let speed = (had - head) as f64 / (len - head) as f64;
    let count = (len - head).div_ceil(hop) + 1;
    let mut starts = vec![first];
    for k in 1..=count {
        let wanted = first + (k as f64 * hop as f64 * speed) as i64;
        // Not on into the next attack: it belongs behind the point.
        let last = (to as i64 - 2 * hop as i64).max(first);
        let next = starts[k - 1] + hop as i64;
        starts.push(best_start(&guide, wanted.min(last - reach), next, reach, hop).min(last));
    }
    let window: Vec<f32> = (0..2 * hop).map(|i| 0.5 - 0.5 * (std::f32::consts::PI * i as f32 / hop as f32).cos()).collect();
    let mut out: Vec<Vec<f32>> = channels.iter().map(as_it_is).collect();
    for (c, out) in channels.iter().zip(&mut out) {
        for (i, x) in out.iter_mut().enumerate().skip(head) {
            let k = (i - head) / hop;
            let within = (i - head) % hop;
            // The end of one piece and the beginning of the next.
            let (a, b) = (read(c, starts[k] + (hop + within) as i64), read(c, starts[k + 1] + within as i64));
            *x = a * window[hop + within] + b * window[within];
        }
    }
    lead_in(channels, &mut out, to, samples(INTO).min(had / 3).min(len / 3));
    out
}

/// Fades the end of `out` into the sound right before `to`, which is what leads to the next point.
fn lead_in(channels: &[Vec<f32>], out: &mut [Vec<f32>], to: usize, fade: usize) {
    let len = out.first().map_or(0, Vec::len);
    let pairs = |c: usize| {
        let (made, own) = (out[c].get(len - fade..).unwrap_or_default(), channels[c].get(to.saturating_sub(fade)..to).unwrap_or_default());
        made.iter().copied().zip(own.iter().copied()).collect::<Vec<_>>()
    };
    let all: Vec<Vec<(f32, f32)>> = (0..out.len()).map(pairs).collect();
    // How alike the two are: 1 when they are the same, so that one that isn't leaves no hole.
    let sum = |f: fn(&(f32, f32)) -> f32| all.iter().flatten().map(f).sum::<f32>();
    let power = (sum(|(a, _)| a * a) * sum(|(_, b)| b * b)).sqrt();
    let alike = if power > 1e-12 { (sum(|(a, b)| a * b) / power).clamp(-0.6, 1.0) } else { 1.0 };
    for (out, pairs) in out.iter_mut().zip(all) {
        for (i, (a, b)) in pairs.into_iter().enumerate() {
            let part = (i + 1) as f32 / (fade + 1) as f32;
            let loud = ((1.0 - part).powi(2) + part * part + 2.0 * part * (1.0 - part) * alike).sqrt();
            out[len - fade + i] = (a * (1.0 - part) + b * part) / loud;
        }
    }
}

/// Where what is at `at` goes.
pub fn moved(points: &[Point], at: f64) -> f64 {
    between_points(points.iter().map(|p| (p.0 as f64, p.1 as f64)), at)
}

/// Where what is heard at `at` comes from.
pub fn origin(points: &[Point], at: f64) -> f64 {
    between_points(points.iter().map(|p| (p.1 as f64, p.0 as f64)), at)
}

fn between_points(points: impl Iterator<Item = (f64, f64)>, at: f64) -> f64 {
    let mut last: Option<(f64, f64)> = None;
    for p in points {
        if at <= p.0 {
            return match last {
                Some(l) if p.0 > l.0 => l.1 + (p.1 - l.1) * (at - l.0) / (p.0 - l.0),
                _ => p.1 + at - p.0,
            };
        }
        last = Some(p);
    }
    last.map_or(at, |l| l.1 + at - l.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn hits(at: &[usize], len: usize) -> Vec<f32> {
        let mut x = vec![0.0; len];
        for h in at {
            for i in 0..9000.min(len - h) {
                x[h + i] += (i as f32 * 0.09).sin() * 0.7 * (-(i as f32) / 1800.0).exp();
            }
        }
        x
    }

    #[test]
    fn attacks_go_where_their_points_are_as_they_were() {
        let sound = vec![hits(&[0, 25_000, 47_000, 73_000], 96_000), hits(&[0, 25_000, 47_000, 73_000], 96_000)];
        let points = [(0, 0), (25_000, 24_000), (47_000, 48_000), (73_000, 72_000), (96_000, 96_000)];
        let done = warp(&sound, RATE, &points, None);
        assert_eq!((done.len(), done[0].len()), (2, 96_000));
        for (from, to) in &points[..4] {
            // 30 ms of each hit, to the bit.
            assert_eq!(done[0][*to..to + 1400], sound[0][*from..from + 1400], "{from}");
        }
        assert_eq!(done[0], done[1]);
        // Nothing sounds twice: the level right before each attack is that of a hit dying away.
        for (_, to) in &points[1..4] {
            assert!(done[0][to - 2000..to - 1].iter().all(|x| x.abs() < 0.02));
        }
        // Moving one point changes the two stretches beside it only, also when the others come from before.
        let mut other = points;
        other[2].1 = 50_000;
        let again = warp(&sound, RATE, &other, Some((&done, &points)));
        assert_eq!(again, warp(&sound, RATE, &other, None));
        assert_eq!((&again[0][..24_000], &again[0][72_000..]), (&done[0][..24_000], &done[0][72_000..]));
        assert_eq!(warp(&sound, RATE, &[(0, 0), (30_000, 30_000), (96_000, 96_000)], None), sound);
    }

    #[test]
    fn a_tone_keeps_its_pitch_and_level_however_it_is_stretched() {
        let tone: Vec<f32> = (0..96_000).map(|i| (i as f32 * std::f32::consts::TAU * 220.0 / 48_000.0).sin() * 0.5).collect();
        for long in [60_000, 80_000, 110_000, 180_000] {
            let done = warp(std::slice::from_ref(&tone), RATE, &[(0, 0), (96_000, long)], None).swap_remove(0);
            assert_eq!(done.len(), long);
            let crossings = done.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32;
            let pitch = crossings * 48_000.0 / long as f32;
            assert!((pitch - 220.0).abs() < 1.5, "{long}: {pitch} Hz");
            for (i, part) in done[..long - 1000].chunks(960).enumerate() {
                let rms = (part.iter().map(|x| x * x).sum::<f32>() / part.len() as f32).sqrt();
                assert!((rms - 0.3535).abs() < 0.06, "{long}: {rms} at {i}");
            }
        }
    }

    #[test]
    fn places_are_followed_both_ways_and_odd_points_do_no_harm() {
        let points = [(0, 0), (100, 200), (300, 300)];
        assert_eq!((moved(&points, 50.0), moved(&points, 200.0), moved(&points, 350.0)), (100.0, 250.0, 350.0));
        assert_eq!((origin(&points, 100.0), origin(&points, 250.0)), (50.0, 200.0));
        let short = vec![vec![0.5; 40]];
        for points in [vec![(0, 0), (40, 7)], vec![(0, 0), (1, 900), (40, 901)], vec![(0, 0), (0, 5), (40, 45)], vec![(0, 0)], vec![]] {
            let done = warp(&short, RATE, &points, None);
            assert!(done[0].len() == points.last().map_or(0, |p| p.1) && done[0].iter().all(|x| x.is_finite() && x.abs() < 1.5), "{points:?}");
        }
    }
}
