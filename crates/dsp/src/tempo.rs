//! Finding the tempo and the beats of a recording: how much the sound gets louder, band by band, tells where notes begin; the
//! time after which that repeats is the beat; and the beats are the path that falls on beginnings at that pace, so they follow
//! a band that speeds up or slows down a little.

use rustfft::{FftPlanner, num_complex::Complex};

/// How often the sound is looked at, in times a second.
const LOOKS: f64 = 200.0;
/// What a look is compared with, in seconds before it.
const BACK: f64 = 0.02;
/// The slowest and fastest beat looked for, in beats per minute.
const SLOWEST: f64 = 45.0;
const FASTEST: f64 = 215.0;

/// The beats of a recording.
#[derive(Debug, Clone, PartialEq)]
pub struct Beats {
    /// In beats per minute: of all of it when it is steady, else the middle one.
    pub bpm: f64,
    /// One tempo fits from the first beat to the last.
    pub steady: bool,
    /// The slowest and the fastest it gets, over four beats.
    pub range: (f64, f64),
    /// Where the beats are, in samples; of a steady tempo, where it has them.
    pub at: Vec<f64>,
    /// Which of the first four is the first of a bar, most likely.
    pub first: usize,
    /// How sure it is, 0 to 1.
    pub sure: f32,
}

/// What a look at the sound finds: how much gets louder in all bands and in the lowest, and the notes that sound.
struct Looks {
    rise: Vec<f32>,
    low: Vec<f32>,
    /// Levels of 48 semitones, for each look.
    notes: Vec<[f32; 48]>,
}

/// The beats of a sound of a few seconds at least; `None` when it has none.
pub fn beats(channels: &[Vec<f32>], rate: u32) -> Option<Beats> {
    let rate = f64::from(rate.max(1));
    let len = channels.iter().map(Vec::len).max().unwrap_or(0);
    if len < (4.0 * rate) as usize {
        return None;
    }
    let looks = look(channels, len, rate);
    let rise = evened(&looks.rise);
    if rise.iter().all(|x| *x <= 0.0) {
        return None;
    }
    let period = pace(&rise)?;
    let path = follow(&rise, period);
    if path.len() < 8 {
        return None;
    }
    // The looks are at the middle of their windows.
    let at: Vec<f64> = path.iter().map(|k| finer(&rise, *k) * rate / LOOKS).collect();
    let late = lateness(channels, rate, &at);
    let on: f32 = path.iter().map(|k| rise[*k]).sum::<f32>() / path.len() as f32;
    let all: f32 = rise.iter().sum::<f32>() / rise.len() as f32;
    let sure = ((on / all.max(1e-9) - 1.0) / 5.0).clamp(0.0, 1.0);
    let first = first_of_bar(&looks, &path);
    let mut found = settled(at, rate, first, sure);
    let all = median(late.iter().flatten().copied().collect()).unwrap_or(BACK * 0.5 * rate);
    if found.steady {
        found.at.iter_mut().for_each(|b| *b -= all);
    } else {
        found.at.iter_mut().zip(&late).for_each(|(b, own)| *b -= own.unwrap_or(all));
    }
    Some(found)
}

fn median(mut x: Vec<f64>) -> Option<f64> {
    x.sort_by(f64::total_cmp);
    x.get(x.len() / 2).copied()
}

/// How many samples after its attack each beat was found, where the sound has one: the looks are too long to tell.
fn lateness(channels: &[Vec<f32>], rate: f64, beats: &[f64]) -> Vec<Option<f64>> {
    let step = (rate * 0.001).max(1.0);
    let (around, side) = (40_i64, 12_usize);
    let level = |from: f64| {
        let (a, b) = (from.max(0.0) as usize, (from + step).max(0.0) as usize);
        // What is high counts most: low notes sounding on hide where a new one begins.
        let part =
            |c: &Vec<f32>| c.get(a..b.min(c.len())).map_or(0.0, |x| x.windows(2).map(|w| (w[1] - w[0]).powi(2)).filter(|x| x.is_finite()).sum());
        channels.iter().map(part).sum::<f32>()
    };
    let one = |beat: &f64| {
        // Milliseconds around the beat, and how much louder the 12 after each are than the 12 before.
        let all: Vec<f32> = (-around..around).map(|k| level(beat + k as f64 * step)).collect();
        let most = all.iter().copied().fold(0.0, f32::max);
        let louder = (side..all.len() - side).map(|k| {
            let (was, now) = (all[k - side..k].iter().sum::<f32>(), all[k..k + side].iter().sum::<f32>());
            // An attack begins with a loud millisecond: else the place before it would do as well.
            (k, if all[k] > most * 0.02 { now / (was + most * 0.01) } else { 0.0 })
        });
        let (k, by) = louder.max_by(|a, b| a.1.total_cmp(&b.1))?;
        (by > 2.0).then(|| -((k as i64 - around) as f64) * step)
    };
    beats.iter().map(one).collect()
}

/// One tempo for all the beats when they keep to it, else the beats as they were found.
fn settled(at: Vec<f64>, rate: f64, first: usize, sure: f32) -> Beats {
    let (start, step) = line(&at);
    let off = |start: f64, step: f64| {
        let mut far: Vec<f64> = at.iter().enumerate().map(|(i, x)| (x - start - step * i as f64).abs() / rate).collect();
        far.sort_by(f64::total_cmp);
        // Nine in ten: a fill or a pause may throw some off.
        far[far.len() * 9 / 10]
    };
    let four = |w: &[f64]| 60.0 * rate * (w.len() - 1) as f64 / (w[w.len() - 1] - w[0]);
    let mut paces: Vec<f64> = at.windows(9.min(at.len())).map(four).collect();
    paces.sort_by(f64::total_cmp);
    let range = (paces[paces.len() / 20], paces[paces.len() - 1 - paces.len() / 20]);
    let bpm = 60.0 * rate / step;
    if off(start, step) > 0.035 {
        return Beats { bpm: hundredths(paces[paces.len() / 2]), steady: false, range, at, first, sure };
    }
    // Recordings made to a click have a whole number, as long as it fits from end to end.
    let whole = bpm.round();
    let drift = (60.0 / bpm - 60.0 / whole).abs() * at.len() as f64;
    let bpm = if drift < 0.03 { whole } else { hundredths(bpm) };
    let exact = 60.0 * rate / bpm;
    let middle = (at.len() - 1) as f64 / 2.0;
    let start = start + (step - exact) * middle;
    let steady = (0..at.len()).map(|i| start + exact * i as f64).collect();
    Beats { bpm, steady: true, range: (bpm, bpm), at: steady, first, sure }
}

fn hundredths(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// The straight line through the beats: the first one and the time between two. Those far off it don't count.
fn line(at: &[f64]) -> (f64, f64) {
    let fit = |keep: &dyn Fn(usize) -> bool| {
        let (mut n, mut si, mut sx, mut sii, mut six) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (i, x) in at.iter().enumerate().filter(|(i, _)| keep(*i)) {
            let i = i as f64;
            n += 1.0;
            si += i;
            sx += x;
            sii += i * i;
            six += i * x;
        }
        let spread: f64 = n * sii - si * si;
        if spread <= 0.0 {
            return (at[0], (at[at.len() - 1] - at[0]) / (at.len() - 1) as f64);
        }
        let step = (n * six - si * sx) / spread;
        ((sx - step * si) / n, step)
    };
    let mut now = fit(&|_| true);
    for _ in 0..3 {
        let (start, step) = now;
        now = fit(&|i| (at[i] - start - step * i as f64).abs() < step * 0.12);
    }
    now
}

fn look(channels: &[Vec<f32>], len: usize, rate: f64) -> Looks {
    let size = ((rate * 0.043) as usize).next_power_of_two();
    let hop = rate / LOOKS;
    let count = (len as f64 / hop) as usize;
    let window: Vec<f32> = (0..size).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos()).collect();
    let forward = FftPlanner::<f32>::new().plan_fft_forward(size);
    let mix = channels.len().max(1) as f32;
    // A third of an octave each, from 30 Hz.
    let bin = |hz: f64| ((hz * size as f64 / rate) as usize).min(size / 2);
    let mut bands: Vec<(usize, usize)> =
        (0..28).map(|b| (bin(30.0 * 2_f64.powf(f64::from(b) / 3.0)), bin(30.0 * 2_f64.powf(f64::from(b + 1) / 3.0)))).collect();
    bands.iter_mut().for_each(|b| b.1 = b.1.max(b.0 + 1));
    let lows = bands.iter().filter(|b| b.0 as f64 * rate / (size as f64) < 130.0).count().max(1);
    let notes: Vec<usize> = (0..48).map(|n| bin(130.81 * 2_f64.powf(f64::from(n) / 12.0))).collect();
    let one = |k: usize| {
        let begin = (k as f64 * hop) as i64 - (size / 2) as i64;
        let sample = |i: usize| {
            let at = usize::try_from(begin + i as i64).ok();
            at.map_or(0.0, |at| channels.iter().filter_map(|c| c.get(at)).filter(|x| x.is_finite()).sum::<f32>() / mix)
        };
        let mut x: Vec<Complex<f32>> = window.iter().enumerate().map(|(i, w)| Complex::new(sample(i) * w, 0.0)).collect();
        forward.process(&mut x);
        let scale = 4.0 / size as f32;
        let levels: Vec<f32> =
            bands.iter().map(|(a, b)| (1.0 + 1000.0 * scale * x[*a..*b].iter().map(|v| v.norm()).sum::<f32>() / (b - a) as f32).ln()).collect();
        let mut tones = [0.0; 48];
        tones.iter_mut().zip(&notes).for_each(|(t, k)| *t = (1.0 + 1000.0 * scale * x[*k].norm()).ln());
        (levels, tones)
    };
    let workers = std::thread::available_parallelism().map_or(1, usize::from).clamp(1, 8);
    let each = count.div_ceil(workers).max(1);
    let found: Vec<(Vec<f32>, [f32; 48])> = std::thread::scope(|s| {
        let one = &one;
        let threads: Vec<_> = (0..count).step_by(each).map(|a| s.spawn(move || (a..(a + each).min(count)).map(one).collect::<Vec<_>>())).collect();
        threads.into_iter().flat_map(|t| t.join().unwrap_or_default()).collect()
    });
    // Beside what was there 20 ms before.
    let back = (BACK * LOOKS) as usize;
    let rise = |k: usize, bands: std::ops::Range<usize>| {
        k.checked_sub(back)
            .map_or(0.0, |b| found[k].0[bands.clone()].iter().zip(&found[b].0[bands]).map(|(now, was)| (now - was).max(0.0)).sum::<f32>())
    };
    Looks {
        rise: (0..found.len()).map(|k| rise(k, 0..bands.len())).collect(),
        low: (0..found.len()).map(|k| rise(k, 0..lows)).collect(),
        notes: found.iter().map(|f| f.1).collect(),
    }
}

/// What stands out from the half second around it, so that loud parts don't count more than soft ones.
fn evened(x: &[f32]) -> Vec<f32> {
    let half = (LOOKS / 4.0) as usize;
    let mut sums = vec![0.0_f64];
    let mut squares = vec![0.0_f64];
    for v in x {
        sums.push(sums[sums.len() - 1] + f64::from(*v));
        squares.push(squares[squares.len() - 1] + f64::from(*v).powi(2));
    }
    let wide = half * 8;
    (0..x.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(half), (i + half + 1).min(x.len()));
            let mean = (sums[b] - sums[a]) / (b - a) as f64;
            let (a, b) = (i.saturating_sub(wide), (i + wide + 1).min(x.len()));
            let level = ((squares[b] - squares[a]) / (b - a) as f64).sqrt();
            ((f64::from(x[i]) - mean).max(0.0) / (level + 0.05)) as f32
        })
        .collect()
}

/// The time between beats, in looks: what `rise` repeats after, nearest to a pace people tap. Whether a beat counts as one or
/// two is a matter of taste: under 80 and over 150 beats a minute it may be the other.
fn pace(rise: &[f32]) -> Option<f64> {
    let (shortest, longest) = (60.0 * LOOKS / FASTEST, 60.0 * LOOKS / SLOWEST);
    let most = ((longest * 4.0) as usize + 2).min(rise.len() / 2);
    let again: Vec<f64> =
        (0..most).map(|lag| rise.iter().zip(&rise[lag..]).map(|(a, b)| f64::from(a * b)).sum::<f64>() / (rise.len() - lag) as f64).collect();
    let near = |lag: f64| {
        // Players aren't exact: the best within 1.5 %.
        let (a, b) = ((lag * 0.985).floor() as usize, (lag * 1.015).ceil() as usize);
        (a..=b).filter_map(|i| again.get(i)).copied().fold(0.0, f64::max)
    };
    let steps = (longest / shortest).log2() * 240.0;
    let score = |lag: f64| {
        let tapped = ((60.0 * LOOKS / lag / 112.0).log2() / 0.8).powi(2);
        let repeats = near(lag) + 0.6 * near(lag * 2.0) + 0.4 * near(lag * 4.0) + 0.2 * near(lag * 3.0);
        repeats * (-0.5 * tapped).exp()
    };
    let paces = (0..=steps as usize).map(|i| shortest * 2_f64.powf(i as f64 / 240.0));
    let best = paces.map(|lag| (lag, score(lag))).max_by(|a, b| a.1.total_cmp(&b.1)).filter(|b| b.1 > 1e-6)?;
    // Finer, from what it repeats after four times.
    let four = best.0 * 4.0;
    let (a, b) = ((four * 0.985).floor() as usize, (four * 1.015).ceil() as usize);
    let peak = (a.max(1)..=b.min(again.len().saturating_sub(2))).max_by(|x, y| again[*x].total_cmp(&again[*y]));
    Some(peak.map_or(best.0, |p| (p as f64) / 4.0).clamp(best.0 * 0.985, best.0 * 1.015))
}

/// The looks the beats are at: the path through the strongest beginnings that keeps to `period` best.
fn follow(rise: &[f32], period: f64) -> Vec<usize> {
    const TIGHT: f64 = 100.0;
    let (from, to) = ((period * 0.5) as usize, (period * 2.0) as usize);
    let costs: Vec<f64> = (0..=to).map(|d| if d < from.max(1) { f64::MAX } else { TIGHT * (d as f64 / period).ln().powi(2) }).collect();
    let mut best: Vec<f64> = Vec::with_capacity(rise.len());
    let mut before: Vec<Option<usize>> = Vec::with_capacity(rise.len());
    for i in 0..rise.len() {
        let last = (from.max(1)..=to.min(i)).map(|d| (i - d, best[i - d] - costs[d])).max_by(|a, b| a.1.total_cmp(&b.1)).filter(|b| b.1 > 0.0);
        best.push(f64::from(rise[i]) + last.map_or(0.0, |l| l.1));
        before.push(last.map(|l| l.0));
    }
    let end = rise.len().saturating_sub(to.max(1));
    let Some(mut at) = (end..rise.len()).max_by(|a, b| best[*a].total_cmp(&best[*b])) else { return Vec::new() };
    let mut path = vec![at];
    while let Some(b) = before[at] {
        path.push(b);
        at = b;
    }
    path.reverse();
    // Silence before the first note and after the last has no beats.
    let mean = path.iter().map(|k| rise[*k]).sum::<f32>() / path.len() as f32;
    let heard = |k: &usize| (k.saturating_sub(6)..(k + 7).min(rise.len())).any(|i| rise[i] > mean * 0.15);
    let (a, b) = (path.iter().position(heard).unwrap_or(0), path.iter().rposition(heard).unwrap_or(0));
    path[a..=b].to_vec()
}

/// Where the peak near look `k` is between looks.
fn finer(rise: &[f32], k: usize) -> f64 {
    let top = (k.saturating_sub(2)..(k + 3).min(rise.len())).max_by(|a, b| rise[*a].total_cmp(&rise[*b])).unwrap_or(k);
    if top == 0 || top + 1 >= rise.len() || rise[top] <= 0.0 {
        return k as f64;
    }
    let (a, b, c) = (f64::from(rise[top - 1]), f64::from(rise[top]), f64::from(rise[top + 1]));
    let bend = a - 2.0 * b + c;
    top as f64 + if bend < 0.0 { (0.5 * (a - c) / bend).clamp(-0.5, 0.5) } else { 0.0 }
}

/// Which of four beats begins the bars: where the low drum falls and the notes change.
fn first_of_bar(looks: &Looks, path: &[usize]) -> usize {
    let notes: Vec<[f32; 48]> = path
        .windows(2)
        .map(|w| {
            let (a, b) = (w[0] + (w[1] - w[0]) / 5, w[1]);
            let mut mean = [0.0; 48];
            looks.notes[a..b].iter().for_each(|n| mean.iter_mut().zip(n).for_each(|(m, x)| *m += x / (b - a) as f32));
            mean
        })
        .collect();
    let change: Vec<f32> =
        (0..notes.len()).map(|i| if i == 0 { 0.0 } else { notes[i].iter().zip(&notes[i - 1]).map(|(a, b)| (a - b).abs()).sum() }).collect();
    let low: Vec<f32> =
        path.iter().map(|k| looks.low[k.saturating_sub(3)..(k + 4).min(looks.low.len())].iter().copied().fold(0.0, f32::max)).collect();
    let share = |x: &[f32], beat: usize| {
        let of = |b: usize| {
            let each: Vec<f32> = x.iter().skip(b).step_by(4).copied().collect();
            each.iter().sum::<f32>() / each.len().max(1) as f32
        };
        of(beat) / (0..4).map(of).sum::<f32>().max(1e-9)
    };
    let score = |beat: usize| share(&change, beat) + share(&low, beat);
    (0..4).max_by(|a, b| score(*a).total_cmp(&score(*b)).then(b.cmp(a))).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;

    struct Song {
        sound: Vec<f32>,
        noise: u32,
    }

    impl Song {
        fn new(seconds: f64) -> Song {
            Song { sound: vec![0.0; (seconds * f64::from(RATE)) as usize], noise: 7 }
        }

        fn add(&mut self, at: f64, long: f64, mut wave: impl FnMut(f64, f32) -> f64) {
            let from = (at * f64::from(RATE)) as usize;
            for i in 0..(long * f64::from(RATE)) as usize {
                self.noise = self.noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let hiss = (self.noise >> 8) as f32 / 8_388_608.0 - 1.0;
                if let Some(x) = self.sound.get_mut(from + i) {
                    *x += wave(i as f64 / f64::from(RATE), hiss) as f32;
                }
            }
        }

        fn kick(&mut self, at: f64) {
            self.add(at, 0.25, |t, _| (t * std::f64::consts::TAU * (50.0 + 90.0 * (-t * 40.0).exp())).sin() * (-t * 14.0).exp() * 0.7);
        }

        fn snare(&mut self, at: f64) {
            self.add(at, 0.2, |t, n| (f64::from(n) * 0.5 + (t * 1200.0).sin() * 0.3) * (-t * 22.0).exp() * 0.6);
        }

        fn hat(&mut self, at: f64, loud: f64) {
            self.add(at, 0.05, |t, n| f64::from(n) * (-t * 90.0).exp() * loud);
        }

        fn chord(&mut self, at: f64, long: f64, root: f64) {
            self.add(at, long, |t, _| {
                let soft = (t * 30.0).min(1.0) * ((long - t) * 20.0).clamp(0.0, 1.0);
                [1.0, 1.26, 1.5].iter().map(|r| (t * root * r * std::f64::consts::TAU).sin()).sum::<f64>() * 0.07 * soft
            });
        }
    }

    /// A rock beat from `start` on, each beat as long as `long` says, with a chord a bar; where its beats are.
    fn band(seconds: f64, start: f64, long: impl Fn(usize) -> f64) -> (Song, Vec<f64>) {
        let mut song = Song::new(seconds);
        let (mut at, mut beats) = (start, Vec::new());
        for i in 0.. {
            let step = long(i);
            if at + step > seconds {
                break;
            }
            match i % 4 {
                0 => song.kick(at),
                2 => {
                    song.kick(at);
                    song.kick(at + step / 2.0);
                }
                _ => song.snare(at),
            }
            song.hat(at, 0.12);
            song.hat(at + step / 2.0, 0.09);
            if i % 4 == 0 {
                song.chord(at, step * 4.0, [220.0, 174.6, 261.6, 196.0][i / 4 % 4]);
            }
            beats.push(at);
            at += step;
        }
        (song, beats)
    }

    fn found(song: &Song) -> Beats {
        beats(std::slice::from_ref(&song.sound), RATE).unwrap()
    }

    #[test]
    fn a_steady_song_has_its_tempo_its_beats_and_its_first_beat() {
        for (bpm, start) in [(120.0, 0.0), (97.0, 0.73), (128.0, 1.31), (80.0, 0.2), (150.0, 0.5), (103.37, 0.4)] {
            let (song, truth) = band(40.0, start, |_| 60.0 / bpm);
            let b = found(&song);
            assert!(b.steady && (b.bpm - bpm).abs() < 0.06, "{bpm}: {} steady {} {:?}", b.bpm, b.steady, b.range);
            let beat = 60.0 / bpm;
            let first = b.at[b.first] / f64::from(RATE);
            let bars = (first - truth[0]) / (beat * 4.0);
            assert!((bars - bars.round()).abs() * beat * 4.0 < 0.004, "{bpm}: a bar begins at {first}, the first at {}", truth[0]);
            assert!(b.sure > 0.4, "{bpm}: {}", b.sure);
        }
    }

    /// Very fast and very slow songs are counted at half or twice their tempo, as many listeners would.
    #[test]
    fn a_fast_song_may_be_counted_at_half_its_tempo() {
        for bpm in [60.0, 74.0, 174.0] {
            let b = found(&band(40.0, 0.1, |_| 60.0 / bpm).0);
            assert!(b.steady && [0.5, 1.0, 2.0].iter().any(|m| (b.bpm - bpm * m).abs() < 0.06), "{bpm}: {}", b.bpm);
        }
    }

    #[test]
    fn a_band_that_drifts_is_followed() {
        let (song, truth) = band(60.0, 0.5, |i| 60.0 / (110.0 + 6.0 * (i as f64 / 18.0).sin()));
        let b = found(&song);
        assert!(!b.steady && (b.bpm - 110.0).abs() < 3.0 && b.range.0 < 107.0 && b.range.1 > 113.0, "{} {:?}", b.bpm, b.range);
        let near = |at: &f64| truth.iter().map(|t| (t - at / f64::from(RATE)).abs()).fold(f64::MAX, f64::min);
        let off = b.at.iter().map(near).fold(0.0, f64::max);
        assert!(off < 0.012 && b.at.len().abs_diff(truth.len()) <= 2, "{off} {} {}", b.at.len(), truth.len());
    }

    #[test]
    fn chords_alone_have_a_tempo_and_silence_has_none() {
        let mut song = Song::new(48.0);
        for i in 0..60 {
            song.chord(0.3 + f64::from(i) * 0.75, 0.7, [220.0, 247.0, 196.0, 174.6][i as usize / 4 % 4]);
        }
        let bpm = found(&song).bpm;
        assert!([80.0, 160.0].iter().any(|b| (bpm - b).abs() < 0.3), "{bpm}");
        assert_eq!(beats(&[vec![0.0; 600_000]], RATE), None);
        assert_eq!(beats(&[vec![0.1; 1000]], RATE), None);
        assert_eq!(beats(&[], RATE), None);
        let mut noise = Song::new(10.0);
        noise.hat(0.0, 0.0);
        let _ = beats(&[noise.sound.iter().map(|x| if x.is_finite() { f32::NAN } else { *x }).collect()], RATE);
    }
}
