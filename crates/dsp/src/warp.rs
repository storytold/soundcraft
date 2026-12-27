//! Stretching a sound between points of it that are put elsewhere in time, its pitch kept: what is at a point, an attack
//! say, sounds there as it was recorded, and what lies between two points is stretched to fit.

use crate::offline::best_start;
use rustfft::{FftPlanner, num_complex::Complex};

/// A place in the sound, and where it goes, in samples.
pub type Point = (usize, usize);

/// How much of the sound after a point stays as it is, in seconds: an attack and its body.
const AFTER: f64 = 0.03;
/// The crossfade into what is before the next point, in seconds.
const INTO: f64 = 0.01;
/// The pieces that are laid over one another, and how far each may move to fit the one before it, in seconds.
const PIECE: f64 = 0.04;
const REACH: f64 = 0.012;

/// How the sound between points is stretched.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Method {
    /// Drums and other sounds with attacks: short pieces laid over one another, each point a new start.
    #[default]
    Rhythmic,
    /// One voice or instrument at a time: its waves are repeated or left out, as few as will do.
    Monophonic,
    /// Chords and whole songs: each partial goes on at its own frequency.
    Polyphonic,
}

impl Method {
    pub const ALL: [Method; 3] = [Method::Rhythmic, Method::Monophonic, Method::Polyphonic];

    pub fn id(self) -> &'static str {
        match self {
            Method::Rhythmic => "rhythmic",
            Method::Monophonic => "monophonic",
            Method::Polyphonic => "polyphonic",
        }
    }

    pub fn from_id(id: &str) -> Option<Method> {
        Method::ALL.into_iter().find(|m| m.id() == id)
    }
}

/// A point, and whether the sound starts anew there.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Mark {
    at: Point,
    fresh: bool,
}

/// How much louder than what is before it an attack is at least.
const RISE: f32 = 1.5;
/// Attacks nearer to a point than this, in seconds, are taken for the point's.
const APART: f64 = 0.05;

/// The level of the sound from `from` to `to`.
fn level(channels: &[Vec<f32>], from: usize, to: usize) -> f32 {
    let sum: f32 = channels.iter().filter_map(|c| c.get(from.min(c.len())..to.min(c.len()))).flatten().map(|x| x * x).sum();
    (sum / (to.saturating_sub(from).max(1) * channels.len().max(1)) as f32).sqrt()
}

/// The attacks that a stretch that doesn't start anew at every point would blur.
fn own_attacks(channels: &[Vec<f32>], rate: f64, method: Method) -> Vec<usize> {
    if method == Method::Rhythmic {
        return Vec::new();
    }
    let found = crate::offline::detect_transients(channels, rate as f32, 0.4);
    found.into_iter().filter(|at| rises(channels, rate, *at)).collect()
}

fn rises(channels: &[Vec<f32>], rate: f64, at: usize) -> bool {
    let ms = |n: f64| (n * rate / 1000.0) as usize;
    level(channels, at, at + ms(15.0)) > RISE * level(channels, at.saturating_sub(ms(20.0)), at.saturating_sub(ms(2.0))) + 1e-5
}

/// `points` with the attacks between them, each where the sound around it goes.
fn marks(channels: &[Vec<f32>], rate: f64, points: &[Point], method: Method, attacks: &[usize]) -> Vec<Mark> {
    let last = points.len().saturating_sub(1);
    let fresh = |i: usize, p: &Point| method == Method::Rhythmic || i == 0 || i == last || rises(channels, rate, p.0);
    let mut all: Vec<Mark> = points.iter().enumerate().map(|(i, p)| Mark { at: *p, fresh: fresh(i, p) }).collect();
    let apart = (APART * rate) as usize;
    for at in attacks {
        let next = all.partition_point(|m| m.at.0 < *at);
        let near = |m: Option<&Mark>| m.is_some_and(|m| m.at.0.abs_diff(*at) < apart);
        if next == 0 || next == all.len() || near(all.get(next)) || near(all.get(next - 1)) {
            continue;
        }
        let to = moved(points, *at as f64).round() as usize;
        if to > all[next - 1].at.1 && to < all[next].at.1 {
            all.insert(next, Mark { at: (*at, to), fresh: true });
        }
    }
    all.dedup_by(|b, a| b.at.0 < a.at.0 || b.at.1 <= a.at.1);
    all
}

/// The parts of a sound from one new start to the next.
fn runs(marks: &[Mark]) -> Vec<&[Mark]> {
    let starts: Vec<usize> = (0..marks.len()).filter(|i| marks[*i].fresh).collect();
    starts.windows(2).map(|w| &marks[w[0]..=w[1]]).collect()
}

/// The sound as `points` place it. They are in order; the first and the last are the sound's ends. What is placed as in
/// `before`, an earlier result of the same method and its points, is taken from there.
pub fn warp(channels: &[Vec<f32>], rate: u32, points: &[Point], method: Method, before: Option<(&[Vec<f32>], &[Point])>) -> Vec<Vec<f32>> {
    let rate = f64::from(rate.max(1));
    let attacks = own_attacks(channels, rate, method);
    let marked = marks(channels, rate, points, method, &attacks);
    let was = before.map(|(sound, points)| (sound, marks(channels, rate, points, method, &attacks)));
    let earlier = |run: &[Mark]| {
        let (sound, was) = was.as_ref()?;
        let at = was.partition_point(|m| m.at.0 < run[0].at.0);
        let old = was.get(at..at + run.len())?;
        let shape = |run: &[Mark]| run.iter().map(|m| (m.at.0, m.at.1.wrapping_sub(run[0].at.1), m.fresh)).collect::<Vec<_>>();
        if shape(old) != shape(run) {
            return None;
        }
        sound.iter().map(|c| c.get(old[0].at.1..old[run.len() - 1].at.1).map(<[f32]>::to_vec)).collect::<Option<Vec<_>>>()
    };
    let one = |run: &[Mark]| -> Vec<Vec<f32>> {
        if let Some(parts) = earlier(run) {
            return parts;
        }
        let (a, b) = (run[0].at, run[run.len() - 1].at);
        let (had, len) = (b.0 - a.0, b.1 - a.1);
        let steady = run.iter().all(|m| m.at.0 - a.0 == m.at.1 - a.1);
        let made = match method {
            _ if steady => None,
            Method::Rhythmic => None,
            Method::Monophonic => waves(channels, rate, a.0, &head_first(run, had, len, (AFTER * rate) as usize)),
            Method::Polyphonic => partials(channels, rate, a.0, run),
        };
        made.unwrap_or_else(|| between(channels, rate, (a.0, b.0), len))
    };
    let all = runs(&marked);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(1, usize::from).clamp(1, 8);
    let mut done: Vec<(usize, Vec<Vec<f32>>)> = std::thread::scope(|s| {
        let work = || {
            let mut found = Vec::new();
            loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(run) = all.get(i) else { return found };
                found.push((run[0].at.1, one(run)));
            }
        };
        let threads: Vec<_> = (0..workers).map(|_| s.spawn(work)).collect();
        threads.into_iter().flat_map(|t| t.join().unwrap_or_default()).collect()
    });
    done.sort_by_key(|d| d.0);
    let len = points.last().map_or(0, |p| p.1);
    let mut out = vec![vec![0.0; len]; channels.len()];
    for (at, parts) in done {
        for (to, part) in out.iter_mut().zip(parts) {
            if let Some(to) = to.get_mut(at..at + part.len()) {
                to.copy_from_slice(&part);
            }
        }
    }
    out
}

/// A run's places from its start, going on from a head that stays as it is.
fn head_first(run: &[Mark], had: usize, len: usize, head: usize) -> Vec<Point> {
    let head = head.min(had / 3).min(len / 3);
    let (from, to) = run[0].at;
    let mut places = vec![(head, head)];
    let apart = |p: &Point, last: Point| p.0 > last.0 && p.1 > last.1;
    for p in run[1..run.len() - 1].iter().map(|m| (m.at.0 - from, m.at.1 - to)) {
        if apart(&p, places[places.len() - 1]) && p.0 < had && p.1 < len {
            places.push(p);
        }
    }
    places.push((had, len));
    places
}

fn read(c: &[f32], at: i64) -> f32 {
    usize::try_from(at).ok().and_then(|i| c.get(i)).copied().unwrap_or(0.0)
}

fn taken(channels: &[Vec<f32>], from: usize, len: usize) -> Vec<Vec<f32>> {
    channels.iter().map(|c| (0..len).map(|i| read(c, (from + i) as i64)).collect()).collect()
}

/// One voice: it plays on as it is until it is too far from where it should be, then goes on a few whole waves earlier or
/// later, where it is most alike.
fn waves(channels: &[Vec<f32>], rate: f64, from: usize, places: &[Point]) -> Option<Vec<Vec<f32>>> {
    const STEP: f64 = 0.012;
    const LATE: f64 = 0.008;
    const LONGEST_WAVE: f64 = 0.016;
    let samples = |seconds: f64| (seconds * rate) as usize;
    let (head, (had, len)) = (places[0].0, *places.last()?);
    let hop = samples(STEP);
    if had.min(len) < 6 * hop || hop < 16 {
        return None;
    }
    let mix = channels.len().max(1) as f32;
    let guide = |at: i64| channels.iter().map(|c| read(c, at)).sum::<f32>() / mix;
    let (start, end) = (from as i64, (from + had) as i64);
    let mut out = taken(channels, from, len);
    let last = end - 2 * hop as i64;
    // Where the piece under the pointer comes from: `at` in the result is `at + shift` in the sound.
    let mut now = start + head as i64;
    let mut at = head;
    while at < len {
        let wanted = start + origin(places, at as f64) as i64;
        let off = (now - wanted).abs() > samples(LATE) as i64 || now > last;
        let reach = samples(LONGEST_WAVE) as i64;
        let next = if off { best_start(&guide, wanted.min(last - reach), now, reach, 2 * hop) } else { now };
        for (c, out) in channels.iter().zip(&mut out) {
            for i in 0..hop.min(len - at) {
                let part = if next == now { 1.0 } else { 0.5 - 0.5 * (std::f32::consts::PI * (i as f32 + 0.5) / hop as f32).cos() };
                out[at + i] = read(c, now + i as i64) * (1.0 - part) + read(c, next + i as i64) * part;
            }
        }
        now = next + hop as i64;
        at += hop;
    }
    lead_in(channels, &mut out, from + had, samples(INTO));
    Some(out)
}

type Bin = Complex<f32>;

/// Chords and songs: a spectrum every quarter of a window, each partial turned on by as much as it turns in that time where
/// the sound comes from, so it keeps its frequency and goes on without a break. All channels turn alike, which keeps their
/// place between the speakers.
fn partials(channels: &[Vec<f32>], rate: f64, from: usize, run: &[Mark]) -> Option<Vec<Vec<f32>>> {
    let (a, b) = (run[0].at, run[run.len() - 1].at);
    let (had, len) = (b.0 - a.0, b.1 - a.1);
    let mut size = ((0.085 * rate) as usize).next_power_of_two();
    while size * 2 > had.min(len) {
        size /= 2;
    }
    if (size as f64) < 0.018 * rate {
        return waves(channels, rate, from, &head_first(run, had, len, (AFTER * rate) as usize));
    }
    let hop = size / 4;
    let places = head_first(run, had, len, ((AFTER * rate) as usize).max(size / 2));
    let head = places[0].0;
    let mut plan = FftPlanner::new();
    let (forward, back) = (plan.plan_fft_forward(size), plan.plan_fft_inverse(size));
    let window: Vec<f32> = (0..size).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos()).collect();
    let spectrum = |c: &[f32], middle: i64| {
        let begin = from as i64 + middle - (size / 2) as i64;
        let mut bins: Vec<Bin> = window.iter().enumerate().map(|(i, w)| Bin::new(read(c, begin + i as i64) * w, 0.0)).collect();
        forward.process(&mut bins);
        bins
    };
    // The window never looks on into the next attack.
    let last = had as i64 - (size / 2) as i64;
    let mut out = taken(channels, from, len);
    out.iter_mut().for_each(|c| c[head..].fill(0.0));
    let mut before: Vec<Vec<Bin>> = Vec::new();
    let scale = 1.0 / (1.5 * size as f32);
    let count = (len - head + size / 2).div_ceil(hop) as i64;
    for k in -2..=count {
        let middle = head as i64 + k * hop as i64;
        let place = if k > 0 { (origin(&places, middle as f64) as i64).min(last) } else { middle };
        let mut now: Vec<Vec<Bin>> = channels.iter().map(|c| spectrum(c, place)).collect();
        if k > 0 {
            let ago: Vec<Vec<Bin>> = channels.iter().map(|c| spectrum(c, place - hop as i64)).collect();
            turn(&mut now, &ago, &before);
        }
        for (bins, out) in now.iter().zip(&mut out) {
            let mut sound = bins.clone();
            for i in 1..size / 2 {
                sound[size - i] = sound[i].conj();
            }
            back.process(&mut sound);
            let begin = middle - (size / 2) as i64;
            for (i, (x, w)) in sound.iter().zip(&window).enumerate() {
                if let Some(o) = usize::try_from(begin + i as i64).ok().filter(|at| *at >= head).and_then(|at| out.get_mut(at)) {
                    *o += x.re * w * scale;
                }
            }
        }
        before = now;
    }
    lead_in(channels, &mut out, from + had, (1.5 * INTO * rate) as usize);
    Some(out)
}

/// Turns the partials of `now` to where they are after those of `before`, going on as they do from `ago` to `now`. What is
/// around a peak turns with it.
fn turn(now: &mut [Vec<Bin>], ago: &[Vec<Bin>], before: &[Vec<Bin>]) {
    let half = now.first().map_or(0, |c| c.len() / 2 + 1);
    let power: Vec<f32> = (0..half).map(|k| now.iter().map(|c| c[k].norm_sqr()).sum()).collect();
    let around = |k: usize| (k.saturating_sub(2)..=(k + 2).min(half - 1)).filter(move |i| *i != k);
    let peaks: Vec<usize> =
        (0..half).filter(|k| power[*k] > 1e-12 && around(*k).all(|i| power[*k] > power[i] || (power[*k] == power[i] && *k < i))).collect();
    for (i, peak) in peaks.iter().enumerate() {
        let from = if i == 0 { 0 } else { (peaks[i - 1] + peak) / 2 + 1 };
        let to = peaks.get(i + 1).map_or(half - 1, |next| (peak + next) / 2);
        // By the channel it is loudest in.
        let loudest = (0..now.len()).max_by(|a, b| now[*a][*peak].norm_sqr().total_cmp(&now[*b][*peak].norm_sqr())).unwrap_or(0);
        let (Some(ago), Some(before)) = (ago.get(loudest), before.get(loudest)) else { continue };
        let by = before[*peak] * ago[*peak].conj();
        let by = if by.norm() > 1e-20 { by / by.norm() } else { Bin::new(1.0, 0.0) };
        for c in now.iter_mut() {
            c[from..=to].iter_mut().for_each(|x| *x *= by);
        }
    }
}

/// The sound from `from` to `to`, `len` samples long.
fn between(channels: &[Vec<f32>], rate: f64, (from, to): (usize, usize), len: usize) -> Vec<Vec<f32>> {
    let had = to - from;
    if had == len || had == 0 {
        return taken(channels, from, len);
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
    let mut out = taken(channels, from, len);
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
        let done = warp(&sound, RATE, &points, Method::Rhythmic, None);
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
        let again = warp(&sound, RATE, &other, Method::Rhythmic, Some((&done, &points)));
        assert_eq!(again, warp(&sound, RATE, &other, Method::Rhythmic, None));
        assert_eq!((&again[0][..24_000], &again[0][72_000..]), (&done[0][..24_000], &done[0][72_000..]));
        assert_eq!(warp(&sound, RATE, &[(0, 0), (30_000, 30_000), (96_000, 96_000)], Method::Rhythmic, None), sound);
    }

    #[test]
    fn a_tone_keeps_its_pitch_and_level_however_it_is_stretched() {
        let tone: Vec<f32> = (0..96_000).map(|i| (i as f32 * std::f32::consts::TAU * 220.0 / 48_000.0).sin() * 0.5).collect();
        for (method, long) in Method::ALL.into_iter().flat_map(|m| [60_000, 80_000, 110_000, 180_000].map(|long| (m, long))) {
            let done = warp(std::slice::from_ref(&tone), RATE, &[(0, 0), (96_000, long)], method, None).swap_remove(0);
            assert_eq!(done.len(), long);
            let crossings = done.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32;
            let pitch = crossings * 48_000.0 / long as f32;
            assert!((pitch - 220.0).abs() < 1.5, "{method:?} {long}: {pitch} Hz");
            for (i, part) in done[..long - 1000].chunks(960).enumerate() {
                let rms = (part.iter().map(|x| x * x).sum::<f32>() / part.len() as f32).sqrt();
                assert!((rms - 0.3535).abs() < 0.06, "{method:?} {long}: {rms} at {i}");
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
            for method in Method::ALL {
                let done = warp(&short, RATE, &points, method, None);
                assert!(done[0].len() == points.last().map_or(0, |p| p.1) && done[0].iter().all(|x| x.is_finite() && x.abs() < 1.5), "{points:?}");
            }
        }
    }

    /// How much of a tone of `hz` is in `x`.
    fn part_of(x: &[f32], hz: f64) -> f64 {
        let turn = |i: usize| i as f64 * hz * std::f64::consts::TAU / f64::from(RATE);
        let shape = |i: usize| 1.0 - (std::f64::consts::TAU * i as f64 / x.len() as f64).cos();
        let sum = x
            .iter()
            .enumerate()
            .fold((0.0, 0.0), |(a, b), (i, x)| (a + f64::from(*x) * shape(i) * turn(i).cos(), b + f64::from(*x) * shape(i) * turn(i).sin()));
        2.0 * sum.0.hypot(sum.1) / x.len() as f64
    }

    /// The least and the most of each tone over the middle of a stretched chord, in dB beside what it should be.
    fn uneven(done: &[f32], tones: &[f64], level: f64) -> f64 {
        let parts = done[6000..done.len() - 6000].as_chunks::<9600>().0.iter();
        let off = parts.flat_map(|x| tones.iter().map(|hz| (20.0 * (part_of(x, *hz) / level).max(1e-6).log10()).abs()));
        off.fold(0.0, f64::max)
    }

    #[test]
    fn a_chord_keeps_its_tones_with_the_method_made_for_it() {
        let tones = [196.0, 246.94, 293.66, 440.0, 659.26];
        let chord: Vec<f32> = (0..144_000)
            .map(|i| tones.iter().map(|hz| (f64::from(i) * hz * std::f64::consts::TAU / 48_000.0).sin() * 0.1).sum::<f64>() as f32)
            .collect();
        for long in [115_000, 170_000, 288_000] {
            let by = |method| uneven(&warp(std::slice::from_ref(&chord), RATE, &[(0, 0), (144_000, long)], method, None)[0], &tones, 0.1);
            let (rhythmic, polyphonic) = (by(Method::Rhythmic), by(Method::Polyphonic));
            assert!(polyphonic < 1.5 && polyphonic < rhythmic, "{long}: {rhythmic} {polyphonic}");
        }
    }

    #[test]
    fn a_voice_is_spliced_seldom_and_a_point_in_a_held_note_is_not_heard() {
        // A voice of 130 Hz with some vibrato.
        let mut turn = 0.0_f64;
        let voice: Vec<f32> = (0..144_000)
            .map(|i| {
                turn += 130.0 * (1.0 + 0.01 * (f64::from(i) * 5.0 * std::f64::consts::TAU / 48_000.0).sin()) / 48_000.0;
                (1..9).map(|h| (turn * f64::from(h) * std::f64::consts::TAU).sin() / f64::from(h)).sum::<f64>() as f32 * 0.25
            })
            .collect();
        let points = [(0, 0), (70_000, 78_000), (144_000, 150_000)];
        // The level from one piece of 20 ms to the next: a splice that doesn't fit makes a hole.
        let holes = |done: &[f32]| {
            let rms: Vec<f32> =
                done[..done.len() - 1000].as_chunks::<960>().0.iter().map(|c| (c.iter().map(|x| x * x).sum::<f32>() / 960.0).sqrt()).collect();
            rms.iter().skip(1).fold(0.0_f32, |m, r| m.max((20.0 * (r / rms[0]).log10()).abs()))
        };
        for method in [Method::Monophonic, Method::Polyphonic] {
            let done = warp(std::slice::from_ref(&voice), RATE, &points, method, None).swap_remove(0);
            assert!(holes(&done) < 1.5, "{method:?}: {}", holes(&done));
            let steepest = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
            assert!(steepest(&done) < steepest(&voice) * 1.3, "{method:?} clicks");
        }
    }

    #[test]
    fn a_hit_over_a_chord_stays_sharp_without_a_point_of_its_own() {
        let hit = 60_000;
        let song: Vec<f32> =
            hits(&[hit], 144_000).iter().enumerate().map(|(i, x)| x + (i as f32 * 0.03).sin() * 0.08 + (i as f32 * 0.041).sin() * 0.08).collect();
        for method in [Method::Monophonic, Method::Polyphonic] {
            let done = warp(&[song.clone(), song.clone()], RATE, &[(0, 0), (144_000, 180_000)], method, None);
            let first = (0..180_000).find(|i| done[0][*i].abs() > 0.3).unwrap();
            assert!(first.abs_diff(75_000) < 300, "{method:?}: {first}");
            let before = level(&done, first - 1200, first - 200);
            assert!(before < 0.1, "{method:?}: heard before it comes, {before}");
            assert_eq!(done[0], done[1]);
            // Again with another end: what is before the hit is the same, taken from before or not.
            let points = [(0, 0), (100_000, 120_000), (144_000, 180_000)];
            let from = warp(std::slice::from_ref(&song), RATE, &points, method, Some((&done[..1], &[(0, 0), (144_000, 180_000)])));
            assert_eq!(from, warp(std::slice::from_ref(&song), RATE, &points, method, None));
        }
    }
}
