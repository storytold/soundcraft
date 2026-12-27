//! Editing a sound in its spectrum: the part of it in an area of time and frequency is taken out, made louder or softer,
//! or repaired from what is around it. An edit adds a difference to the sound, so what is further than a window from the
//! selected time stays as it is to the bit.

mod repair;
mod select;

pub use repair::{Fill, repair};
pub use select::{Selection, Shape, Span, Spot};

use rustfft::{Fft, FftPlanner, num_complex::Complex};
use std::sync::Arc;

type Bin = Complex<f32>;

/// The lowest frequency a picture shows, in Hz.
pub const LOWEST: f64 = 20.0;

/// What isn't heard, in dB.
const SILENCE: f32 = -144.0;

/// Overlapping windows a quarter of their size apart.
struct Frames {
    size: usize,
    hop: usize,
    window: Vec<f32>,
    forward: Arc<dyn Fft<f32>>,
    back: Arc<dyn Fft<f32>>,
}

impl Frames {
    fn new(size: usize) -> Frames {
        let mut plan = FftPlanner::new();
        let window = (0..size).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos()).collect();
        Frames { size, hop: size / 4, window, forward: plan.plan_fft_forward(size), back: plan.plan_fft_inverse(size) }
    }

    /// The sample the window begins at whose middle is at `middle`.
    fn begin(&self, middle: i64) -> i64 {
        middle - (self.size / 2) as i64
    }

    /// The spectrum around `middle`, of `sample(i)`.
    fn analyse(&self, middle: i64, out: &mut [Bin], sample: impl Fn(i64) -> Bin) {
        let begin = self.begin(middle);
        for (i, (o, w)) in out.iter_mut().zip(&self.window).enumerate() {
            *o = sample(begin + i as i64) * *w;
        }
        self.forward.process(out);
    }

    /// Turns a spectrum back into sound, to be added up with those around it.
    fn sound(&self, spectrum: &mut [Bin]) {
        self.back.process(spectrum);
        // The squares of four Hann windows add up to 1.5.
        let scale = 1.0 / (1.5 * self.size as f32);
        for (x, w) in spectrum.iter_mut().zip(&self.window) {
            *x *= *w * scale;
        }
    }
}

fn frames_of(channels: &[Vec<f32>]) -> usize {
    channels.iter().map(Vec::len).min().unwrap_or(0)
}

/// A piece of a sound: the sample it begins at and its channels.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Piece {
    pub start: usize,
    pub channels: Vec<Vec<f32>>,
}

impl Piece {
    pub fn len(&self) -> usize {
        frames_of(&self.channels)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Adds it, `gain` times as loud, to the sound it is a piece of.
    pub fn add_to(&self, sound: &mut [Vec<f32>], gain: f32) {
        for (to, from) in sound.iter_mut().zip(&self.channels) {
            for (x, d) in to.iter_mut().skip(self.start).zip(from) {
                *x += d * gain;
            }
        }
    }
}

/// The window that fits what is selected: long enough to tell its frequencies from those beside it, short enough for its
/// time.
fn size_for(selection: &Selection, rate: f64) -> usize {
    let long = selection.extent().map_or(0.0, |(from, to)| (to - from) * rate).max(1.0);
    let narrow = 4.0 * rate / selection.width().clamp(1.0, rate / 2.0);
    ((long * narrow).sqrt().clamp(256.0, 8192.0) as usize).next_power_of_two()
}

/// The middles of the windows of size `f` that touch the selected time, as counts of their distance.
fn touched(f: &Frames, selection: &Selection, rate: f64, len: usize) -> Option<(i64, i64)> {
    if len == 0 {
        return None;
    }
    let last = len.div_ceil(f.hop) as i64;
    if selection.inverted {
        return Some((0, last));
    }
    let (from, to) = selection.extent()?;
    let at = |seconds: f64| seconds * rate / f.hop as f64;
    let (from, to) = ((at(from) - 0.5).floor().max(0.0) as i64, (at(to) + 0.5).ceil().min(last as f64) as i64);
    (from <= to).then_some((from, to))
}

/// The part of a sound that is selected. Taking it away erases it: the rest and the part add up to the sound.
pub fn part(channels: &[Vec<f32>], rate: u32, selection: &Selection) -> Piece {
    let (len, rate) = (frames_of(channels), f64::from(rate));
    let f = Frames::new(size_for(selection, rate));
    let Some((first, last)) = touched(&f, selection, rate, len) else { return Piece::default() };
    let hop = f.hop as i64;
    let start = f.begin(first * hop).max(0) as usize;
    let end = ((f.begin(last * hop) + f.size as i64).max(0) as usize).min(len);
    let bins = f.size / 2 + 1;
    let weights: Vec<Vec<f32>> = (first..=last)
        .map(|m| {
            let mut w = vec![0.0; bins];
            selection.weights((m * hop) as f64 / rate, hop as f64 / rate, rate / f.size as f64, &mut w);
            w
        })
        .collect();
    let mut found: Vec<Vec<f32>> = vec![vec![0.0; end.saturating_sub(start)]; channels.len()];
    // Two channels at a time, as the halves of a complex sound: the weights are the same for both.
    for (from, to) in channels.chunks(2).zip(found.chunks_mut(2)) {
        // The second time takes what the overlap of the windows left.
        for _ in 0..2 {
            let mut more = vec![Bin::default(); end.saturating_sub(start)];
            let mut bin = vec![Bin::default(); f.size];
            let left = |i: i64| {
                let Some(i) = usize::try_from(i).ok().filter(|i| *i < len) else { return Bin::default() };
                let side = |c: usize| {
                    let taken = i.checked_sub(start).and_then(|i| to.get(c)?.get(i)).copied().unwrap_or(0.0);
                    from.get(c).map_or(0.0, |x| finite(x[i]) - taken)
                };
                Bin::new(side(0), side(1))
            };
            for (m, w) in (first..).zip(&weights) {
                if w.iter().all(|w| *w == 0.0) {
                    continue;
                }
                f.analyse(m * hop, &mut bin, left);
                for (k, b) in bin.iter_mut().enumerate() {
                    *b *= w[k.min(f.size - k)];
                }
                f.sound(&mut bin);
                let begin = f.begin(m * hop) - start as i64;
                for (i, b) in bin.iter().enumerate() {
                    if let Some(x) = usize::try_from(begin + i as i64).ok().and_then(|i| more.get_mut(i)) {
                        *x += b;
                    }
                }
            }
            for (i, x) in more.iter().enumerate() {
                for (c, x) in to.iter_mut().zip([x.re, x.im]) {
                    c[i] += x;
                }
            }
        }
    }
    Piece { start, channels: found }
}

fn finite(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

/// What a picture of a spectrum shows, and how large it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    /// Seconds, from the left to the right edge.
    pub time: Span,
    /// Hz, from the bottom to the top edge, going up by octaves.
    pub hz: Span,
    pub columns: usize,
    pub rows: usize,
    /// Samples in a window: more tell frequencies apart better, fewer times.
    pub size: usize,
}

impl View {
    /// The frequency `up` of the way from the bottom to the top.
    pub fn hz_at(&self, up: f64) -> f64 {
        let (low, high) = self.hz;
        low * (high / low).powf(up)
    }
}

/// The levels, in dB, of a spectrum's picture, row by row from the top: a sine at full scale reads 0. The loudest channel
/// counts, and the loudest of what falls on one point.
pub fn picture(channels: &[Vec<f32>], rate: u32, view: &View) -> Vec<f32> {
    let (columns, rows) = (view.columns, view.rows);
    let mut out = vec![SILENCE; columns * rows];
    let len = frames_of(channels);
    if len == 0 || columns == 0 || rows == 0 || rate == 0 {
        return out;
    }
    let f = Frames::new(view.size.clamp(256, 1 << 15).next_power_of_two());
    let per_hz = f.size as f64 / f64::from(rate);
    // The bins each row shows, from its lower to its upper edge.
    let edges: Vec<f64> = (0..=rows).map(|r| view.hz_at(1.0 - r as f64 / rows as f64) * per_hz).collect();
    let workers = std::thread::available_parallelism().map_or(1, usize::from).min(8);
    let each = columns.div_ceil(workers);
    let work = |first: usize| {
        let on = first..(first + each).min(columns);
        on.map(|c| column(&f, channels, len, f64::from(rate), view, c, &edges)).collect::<Vec<_>>()
    };
    let done: Vec<Vec<f32>> = std::thread::scope(|s| {
        let work = &work;
        let threads: Vec<_> = (0..columns).step_by(each).map(|first| s.spawn(move || work(first))).collect();
        threads.into_iter().flat_map(|t| t.join().unwrap_or_default()).collect()
    });
    for (c, levels) in done.iter().enumerate() {
        for (r, level) in levels.iter().enumerate() {
            out[r * columns + c] = *level;
        }
    }
    out
}

fn column(f: &Frames, channels: &[Vec<f32>], len: usize, rate: f64, view: &View, c: usize, edges: &[f64]) -> Vec<f32> {
    let (from, to) = view.time;
    let wide = (to - from) * rate / view.columns as f64;
    // Not one short sound between two columns is missed, up to a point.
    let looks = (wide / (f.size / 2) as f64).ceil().clamp(1.0, 6.0) as usize;
    let mut power = vec![0.0_f32; f.size / 2 + 1];
    for look in 0..looks {
        let middle = from * rate + wide * (c as f64 + (look as f64 + 0.5) / looks as f64);
        loudest(f, channels, len, middle as i64, &mut power);
    }
    let scale = 4.0 / f.size as f32;
    let db = |p: f32| (10.0 * p.max(1e-30).log10() + 20.0 * scale.log10()).max(SILENCE);
    edges
        .windows(2)
        .map(|e| {
            let (high, low) = (e[0], e[1]);
            if high - low > 1.0 {
                let bins = low.ceil() as usize..=(high.floor() as usize).min(power.len() - 1);
                return db(power.get(bins).unwrap_or_default().iter().copied().fold(0.0, f32::max));
            }
            let at = (high + low) / 2.0;
            let level = |k: usize| db(power.get(k).copied().unwrap_or(0.0));
            let (k, part) = (at.floor() as usize, at.fract() as f32);
            level(k) * (1.0 - part) + level(k + 1) * part
        })
        .collect()
}

/// Raises `power` to that of the loudest channel around `middle`.
fn loudest(f: &Frames, channels: &[Vec<f32>], len: usize, middle: i64, power: &mut [f32]) {
    let mut bin = vec![Bin::default(); f.size];
    for pair in channels.chunks(2) {
        let sample = |i: i64| {
            let Some(i) = usize::try_from(i).ok().filter(|i| *i < len) else { return Bin::default() };
            Bin::new(finite(pair[0][i]), pair.get(1).map_or(0.0, |c| finite(c[i])))
        };
        f.analyse(middle, &mut bin, sample);
        for (k, p) in power.iter_mut().enumerate() {
            let (a, b) = (bin[k], bin[(f.size - k) % f.size].conj());
            let (left, right) = ((a + b) * 0.5, (a - b) * 0.5);
            *p = p.max(left.norm_sqr()).max(right.norm_sqr());
        }
    }
}

/// What is connected to the sound at `spot` and at most `below` dB softer than it, within `time`: the magic wand.
pub fn alike(channels: &[Vec<f32>], rate: u32, size: usize, spot: Spot, below: f32, time: Span) -> Option<Shape> {
    let len = frames_of(channels);
    let f = Frames::new(size.clamp(256, 1 << 15).next_power_of_two());
    let (rate, hop) = (f64::from(rate), f.hop as f64);
    if len == 0 || rate <= 0.0 {
        return None;
    }
    let wide = rate / f.size as f64;
    let bins = f.size / 2 + 1;
    let first = (time.0.max(0.0) * rate / hop).ceil() as usize;
    let last = (time.1 * rate / hop).floor().min(len as f64 / hop) as usize;
    let count = (last + 1).checked_sub(first).filter(|n| *n > 0)?;
    let frame = |i: usize| {
        let mut power = vec![0.0; bins];
        loudest(&f, channels, len, ((first + i) * f.hop) as i64, &mut power);
        power
    };
    let start = ((spot.at * rate / hop).round() as usize).clamp(first, last) - first;
    let own = frame(start);
    // The peak nearest to the pointer, two bins up or down.
    let near = ((spot.hz / wide).round() as usize).min(bins - 1);
    let bin = (near.saturating_sub(2)..=(near + 2).min(bins - 1)).max_by(|a, b| own[*a].total_cmp(&own[*b]))?;
    let least = own[bin] * 10.0_f32.powf(-below / 10.0);
    if own[bin] <= 1e-12 {
        return None;
    }
    // Only the frames it reaches are looked at, outwards from the one clicked.
    let mut spans: Vec<Vec<Span>> = vec![Vec::new(); count];
    let grown = |power: &[f32], seeds: &[bool]| {
        let mut on = vec![false; bins];
        for k in (0..bins).filter(|k| seeds[*k] && power[*k] >= least) {
            let mut fill = |range: &mut dyn Iterator<Item = usize>| range.take_while(|k| power[*k] >= least).for_each(|k| on[k] = true);
            fill(&mut (k..bins));
            fill(&mut (0..=k).rev());
        }
        on
    };
    let mut seeds = vec![false; bins];
    seeds[bin] = true;
    let own = grown(&own, &seeds);
    spans[start] = runs(&own, wide);
    let mut walk = |order: &mut dyn Iterator<Item = usize>| {
        let mut on = own.clone();
        for i in order {
            on = grown(&frame(i), &on);
            if on.iter().all(|x| !x) {
                break;
            }
            spans[i] = runs(&on, wide);
        }
    };
    walk(&mut (start + 1..count));
    walk(&mut (0..start).rev());
    let from = spans.iter().position(|s| !s.is_empty())?;
    let to = spans.iter().rposition(|s| !s.is_empty())?;
    let spans = spans.drain(from..=to).collect();
    Some(Shape::Cells { start: (first + from) as f64 * hop / rate, step: hop / rate, spans })
}

/// The frequencies of the bins that are on, with one bin more on both sides: a window spreads a tone that far.
fn runs(on: &[bool], wide: f64) -> Vec<Span> {
    let mut found: Vec<Span> = Vec::new();
    for k in on.iter().enumerate().filter(|(_, on)| **on).map(|(k, _)| k as f64) {
        let (low, high) = (((k - 1.5) * wide).max(0.0), (k + 1.5) * wide);
        match found.last_mut() {
            Some(last) if low <= last.1 => last.1 = high,
            _ => found.push((low, high)),
        }
    }
    found
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub const RATE: u32 = 48_000;

    pub fn tone(hz: f64, level: f64, len: usize) -> Vec<f32> {
        (0..len).map(|i| ((i as f64 * hz * std::f64::consts::TAU / f64::from(RATE)).sin() * level) as f32).collect()
    }

    pub fn plus(a: &[f32], b: &[f32]) -> Vec<f32> {
        a.iter().zip(b).map(|(a, b)| a + b).collect()
    }

    pub fn square(at: Span, hz: Span) -> Selection {
        Selection { shapes: vec![Shape::Box(Spot { at: at.0, hz: hz.0 }, Spot { at: at.1, hz: hz.1 })], ..Selection::default() }
    }

    /// The level of the difference of two sounds from one sample to another, in dB.
    pub fn apart(a: &[f32], b: &[f32], from: usize, to: usize) -> f64 {
        let sum: f64 = a[from..to].iter().zip(&b[from..to]).map(|(a, b)| f64::from(a - b).powi(2)).sum();
        10.0 * (sum / (to - from) as f64).max(1e-30).log10()
    }

    #[test]
    fn a_tone_is_taken_out_of_another_and_both_add_up() {
        let (low, high) = (tone(440.0, 0.3, 96_000), tone(3000.0, 0.3, 96_000));
        let both = plus(&low, &high);
        let stereo = [both.clone(), low.clone()];
        let part = part(&stereo, RATE, &square((0.5, 1.5), (2700.0, 3300.0)));
        let mut rest = stereo.to_vec();
        part.add_to(&mut rest, -1.0);
        // The tone is some 60 dB down where it was selected, and the other one is as it was.
        assert!(apart(&rest[0], &low, 30_000, 66_000) < -70.0, "{}", apart(&rest[0], &low, 30_000, 66_000));
        assert!(apart(&rest[1], &low, 0, 96_000) < -70.0);
        // Before and after it nothing changed, to the bit.
        let clear = part.start;
        assert!(clear > 15_000 && part.start + part.len() < 81_000, "{clear}");
        assert_eq!(rest[0][..clear], both[..clear]);
        assert_eq!(rest[0][clear + part.len()..], both[clear + part.len()..]);
        part.add_to(&mut rest, 1.0);
        assert!(apart(&rest[0], &both, 0, 96_000) < -130.0);
    }

    #[test]
    fn all_but_the_selection_is_what_it_leaves() {
        let both = plus(&tone(300.0, 0.3, 48_000), &tone(5000.0, 0.2, 48_000));
        let mut selection = square((0.0, 1.0), (200.0, 400.0));
        selection.inverted = true;
        let part = part(std::slice::from_ref(&both), RATE, &selection);
        assert_eq!((part.start, part.len()), (0, 48_000));
        assert!(apart(&part.channels[0], &tone(5000.0, 0.2, 48_000), 8_000, 40_000) < -60.0);
    }

    #[test]
    fn nothing_selected_or_no_sound_is_no_piece() {
        assert!(part(&[vec![0.5; 1000]], RATE, &Selection::default()).is_empty());
        assert!(part(&[], RATE, &square((0.0, 1.0), (0.0, 100.0))).is_empty());
        assert!(part(&[vec![0.5; 1000]], RATE, &square((5.0, 6.0), (0.0, 100.0))).is_empty());
        // As short as a click, at the very start.
        assert!(!part(&[vec![0.5; 10]], RATE, &square((0.0, 0.0001), (0.0, 24_000.0))).is_empty());
    }

    #[test]
    fn a_picture_shows_a_tone_where_and_as_loud_as_it_is() {
        let mut sound = tone(1000.0, 0.5, 96_000);
        sound[..48_000].fill(0.0);
        let view = View { time: (0.0, 2.0), hz: (LOWEST, 20_000.0), columns: 40, rows: 100, size: 4096 };
        for channels in [vec![sound.clone()], vec![vec![0.0; 96_000], sound]] {
            let picture = picture(&channels, RATE, &view);
            let level = |c: usize, r: usize| picture[r * 40 + c];
            let loudest = (0..100).max_by(|a, b| level(30, *a).total_cmp(&level(30, *b))).unwrap();
            let hz = view.hz_at(1.0 - (loudest as f64 + 0.5) / 100.0);
            assert!((hz / 1000.0).log2().abs() < 0.12, "{hz}");
            assert!((level(30, loudest) + 6.0).abs() < 1.5, "{}", level(30, loudest));
            assert!(level(5, loudest) < -120.0);
        }
    }

    #[test]
    fn the_wand_finds_a_tone_from_where_it_begins_to_where_it_ends() {
        let mut sound = tone(2000.0, 0.4, 144_000);
        sound[..48_000].fill(0.0);
        sound[96_000..].fill(0.0);
        let sound = plus(&sound, &tone(500.0, 0.4, 144_000));
        let spot = Spot { at: 1.5, hz: 2010.0 };
        let shape = alike(std::slice::from_ref(&sound), RATE, 2048, spot, 20.0, (0.0, 3.0)).unwrap();
        let found = Selection { shapes: vec![shape], ..Selection::default() };
        let (from, to) = found.extent().unwrap();
        assert!((from - 1.0).abs() < 0.04 && (to - 2.0).abs() < 0.04, "{from} {to}");
        let spans = found.spans(1.5, 0.001);
        assert!(spans.len() == 1 && spans[0].0 > 1800.0 && spans[0].1 < 2200.0, "{spans:?}");
        assert!(alike(&[vec![0.0; 9000]], RATE, 2048, Spot { at: 0.1, hz: 100.0 }, 20.0, (0.0, 1.0)).is_none());
    }
}
