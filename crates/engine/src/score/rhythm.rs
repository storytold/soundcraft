//! From played times to written ones: the grid of each beat, note values that show where the beats are, and beams.

use super::{Bar, BeamAt, Head, Item, Played, QUARTER, ScoreSetup, Value};

/// How the strong and weak places of a measure follow each other.
#[derive(Debug, Clone, Copy)]
pub(super) struct Meter {
    /// A beat, in units; three eighths in a compound meter such as 6/8.
    pub beat: i64,
    pub compound: bool,
    length: i64,
    /// Four beats with a middle.
    halves: bool,
}

impl Meter {
    pub fn of(bar: &Bar) -> Self {
        let whole = 4 * QUARTER;
        let one = whole / i64::from(bar.denominator.clamp(1, 64));
        let compound = bar.denominator >= 8 && bar.numerator.is_multiple_of(3) && bar.numerator > 3;
        let beat = if compound { one * 3 } else { one.min(QUARTER) };
        let beats = bar.length / beat.max(1);
        Self { beat, compound, length: bar.length, halves: beats >= 4 && beats % 2 == 0 }
    }

    /// How strong a place is, `at` units into the measure.
    fn strength(self, at: i64) -> i32 {
        let sub = if self.compound { self.beat / 3 } else { self.beat / 2 };
        if at % self.length.max(1) == 0 {
            6
        } else if self.halves && at % (self.beat * 2) == 0 {
            5
        } else if at % self.beat == 0 {
            4
        } else {
            (0..3).find(|k| at % (sub >> k).max(1) == 0).map_or(0, |k| 3 - k)
        }
    }

    /// The strongest place strictly between two, and where it is.
    fn inside(self, a: i64, b: i64) -> Option<(i32, i64)> {
        let step = 3;
        let mut best: Option<(i32, i64)> = None;
        let mut at = (a / step + 1) * step;
        let from = self.strength(a);
        while at < b {
            let s = self.strength(at);
            // Of equals, the last after a strong start, so that the long note comes first.
            if best.is_none_or(|(had, _)| s > had || (s == had && from >= s)) {
                best = Some((s, at));
            }
            at += step;
        }
        best
    }
}

/// The grid of one beat of a staff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Beat {
    pub start: i64,
    pub length: i64,
    pub grid: i64,
    pub triplet: bool,
}

/// Puts the notes on the grid that suits each beat, and returns the beats.
pub(super) fn quantize(notes: &mut [Played], bars: &[Bar], setup: &ScoreSetup) -> Vec<Beat> {
    let finest = 4 * QUARTER / i64::from(setup.finest.clamp(4, 64));
    let mut beats = Vec::new();
    let mut from = 0;
    for bar in bars {
        let m = Meter::of(bar);
        let mut at = bar.start;
        while at < bar.start + bar.length {
            let length = m.beat.min(bar.start + bar.length - at);
            while notes.get(from).is_some_and(|n| n.start < at) {
                from += 1;
            }
            let starts: Vec<i64> = notes.iter().skip(from).take_while(|n| n.start < at + length).map(|n| n.start - at).collect();
            let thirds = setup.triplets && !m.compound && length == QUARTER;
            let (grid, triplet) = if thirds { grid(&starts, finest) } else { (finest, false) };
            beats.push(Beat { start: at, length, grid, triplet });
            at += length;
        }
    }
    for n in notes {
        let start = snap(&beats, n.start);
        let end = snap(&beats, n.end);
        let least = beat_at(&beats, start).map_or(finest, |b| b.grid);
        *n = Played { start, end: end.max(start + least), ..*n };
    }
    beats
}

/// The grid for notes that start at these places of a beat: halves, unless thirds are clearly nearer.
fn grid(starts: &[i64], finest: i64) -> (i64, bool) {
    let off = |g: i64| starts.iter().map(|s| (s - (s + g / 2) / g * g).abs()).sum::<i64>();
    let on_third = |g: i64| starts.iter().any(|s| (s + g / 2) / g * g % (QUARTER / 2) != 0 && (s + g / 2) / g < QUARTER / g);
    let halves = off(finest);
    let bias = 2 * starts.len() as i64 + 3;
    let eighths = QUARTER / 3;
    let sixteenths = QUARTER / 6;
    if on_third(eighths) && off(eighths) + bias < halves {
        (eighths, true)
    } else if finest <= QUARTER / 4 && starts.len() >= 3 && on_third(sixteenths) && off(sixteenths) + bias * 2 < halves.min(off(eighths)) {
        (sixteenths, true)
    } else {
        (finest, false)
    }
}

pub(super) fn beat_at(beats: &[Beat], at: i64) -> Option<&Beat> {
    let i = beats.partition_point(|b| b.start <= at);
    beats.get(i.checked_sub(1)?).filter(|b| at < b.start + b.length)
}

fn snap(beats: &[Beat], at: i64) -> i64 {
    let Some(b) = beat_at(beats, at) else { return at };
    b.start + ((at - b.start + b.grid / 2) / b.grid.max(1) * b.grid).min(b.length)
}

/// Notes that sound together from one place to another.
#[derive(Debug, Clone)]
pub(super) struct Chord {
    pub start: i64,
    pub end: i64,
    pub notes: Vec<Played>,
}

/// One voice of a measure: its chords cut into values, and the rests between them.
pub(super) fn fill(bar: &Bar, chords: &[Chord], beats: &[Beat], rests: bool) -> Vec<Item> {
    let end = bar.start + bar.length;
    let from = chords.partition_point(|c| c.end <= bar.start);
    let here: Vec<&Chord> = chords.iter().skip(from).take_while(|c| c.start < end).collect();
    if here.is_empty() {
        let value = Value { part: 1, dotted: false, triplet: false };
        return if rests { vec![Item { whole: true, ..item(bar.start, bar.length, value) }] } else { Vec::new() };
    }
    let mut items = Vec::new();
    let mut at = bar.start;
    for c in here {
        let (a, b) = (c.start.max(at), c.end.min(end));
        if b <= a {
            continue;
        }
        cut(bar, beats, at, a, false, &mut |i| items.push(i));
        cut(bar, beats, a, b, true, &mut |mut i| {
            i.heads = c.notes.iter().map(|n| head(n, c, &i)).collect();
            items.push(i);
        });
        at = b;
    }
    cut(bar, beats, at, end, false, &mut |i| items.push(i));
    triplets(beats, &mut items);
    items
}

fn head(n: &Played, c: &Chord, i: &Item) -> Head {
    Head {
        note: n.note,
        id: format!("n{}-{}-{}", n.note.clip.0, n.note.index, i.start),
        pitch: n.pitch,
        step: 0,
        alter: 0,
        octave: 0,
        sign: None,
        tie_start: i.start + i.length < c.end,
        tie_stop: i.start > c.start,
    }
}

fn item(start: i64, length: i64, value: Value) -> Item {
    Item { id: String::new(), start, length, value, heads: Vec::new(), beams: Vec::new(), triplet_start: false, triplet_end: false, whole: false }
}

/// Writes the time from `a` to `b` as values.
fn cut(bar: &Bar, beats: &[Beat], a: i64, b: i64, sounds: bool, out: &mut dyn FnMut(Item)) {
    let m = Meter::of(bar);
    let mut at = a;
    while at < b {
        // Up to the next beat in thirds, and in one by itself.
        let i = beats.partition_point(|x| x.start <= at).saturating_sub(1);
        let thirds = beats.get(i).filter(|x| x.triplet && !(at == x.start && b >= x.start + x.length));
        if let Some(beat) = thirds {
            at = third(beat, at, b, out);
            continue;
        }
        let next = beats.iter().skip(i + 1).find(|x| x.start >= b || (x.triplet && b < x.start + x.length));
        let to = next.map_or(b, |x| x.start.min(b)).max(at + 1);
        while at < to {
            let length = metric(m, at - bar.start, to - bar.start, sounds);
            let value = value(length).unwrap_or(Value { part: 64, dotted: false, triplet: false });
            out(item(at, length, value));
            at += length;
        }
    }
}

fn third(beat: &Beat, at: i64, b: i64, out: &mut dyn FnMut(Item)) -> i64 {
    let left = b.min(beat.start + beat.length) - at;
    // Written as a quarter, a dotted eighth, an eighth and a sixteenth of which three fill the time of two.
    let length = [64, 48, 32, 16].into_iter().find(|v| *v <= left && (*v != 48 || beat.grid == 16)).unwrap_or(left);
    let mut v = value(length * 3 / 2).unwrap_or(Value { part: 16, dotted: false, triplet: true });
    v.triplet = true;
    out(item(at, length, v));
    at + length
}

/// How much of the time from `a` to `b` one value shows without hiding where the beats are.
fn metric(m: Meter, a: i64, b: i64, sounds: bool) -> i64 {
    let mut to = b;
    while to - a > 3 {
        let inside = m.inside(a, to);
        if let (Some(v), Some((strong, _))) = (value(to - a), inside) {
            let (from, until) = (m.strength(a), m.strength(to));
            let allowed = if sounds {
                strong <= from.max(until) + i32::from(!v.dotted && !m.compound)
            } else {
                strong <= from && (!v.dotted || m.compound || to - a < QUARTER)
            };
            if allowed {
                return to - a;
            }
        }
        let Some((_, at)) = inside else { return to - a };
        to = at;
    }
    (to - a).max(1)
}

/// The value that lasts `length` units.
fn value(length: i64) -> Option<Value> {
    (0..7).map(|k| (1u32 << k, (4 * QUARTER) >> k)).find_map(|(part, v)| {
        let dotted = length == v + v / 2;
        (length == v || dotted).then_some(Value { part, dotted, triplet: false })
    })
}

/// Marks where each beat in thirds starts and ends.
fn triplets(beats: &[Beat], items: &mut [Item]) {
    let of = |i: &Item| i.value.triplet.then(|| beat_at(beats, i.start).map(|b| b.start)).flatten();
    let groups: Vec<Option<i64>> = items.iter().map(of).collect();
    for (k, i) in items.iter_mut().enumerate() {
        let Some(Some(here)) = groups.get(k) else { continue };
        i.triplet_start = k.checked_sub(1).and_then(|p| groups.get(p)).copied().flatten() != Some(*here);
        i.triplet_end = groups.get(k + 1).copied().flatten() != Some(*here);
    }
}

fn flags(v: Value) -> usize {
    (v.part.trailing_zeros() as usize).saturating_sub(2)
}

/// Joins the notes shorter than a quarter that belong to the same beat.
pub(super) fn beam(m: Meter, bar: i64, items: &mut [Item]) {
    let plain = |i: &Item| i.value.part == 8 && !i.value.triplet && !i.heads.is_empty();
    // Eighths alone are joined two beats at a time.
    let long = m.halves && !m.compound && m.beat == QUARTER;
    let half = |at: i64| (at - bar) / (m.beat * 2);
    let whole_half: Vec<bool> = items
        .iter()
        .map(|i| long && items.iter().filter(|j| half(j.start) == half(i.start)).all(|j| plain(j) || (j.heads.is_empty() && j.value.part == 8)))
        .collect();
    // In 3/8, 5/8 and 7/8 the eighths go by three or two.
    let odd = !m.compound && m.beat < QUARTER;
    let group = |k: usize, at: i64| {
        let at = at - bar;
        if whole_half.get(k) == Some(&true) {
            return at / (m.beat * 2) * 2;
        }
        let n = at / m.beat;
        if !odd {
            return n;
        }
        let count = m.length / m.beat;
        if count % 2 == 1 && n >= count - 3 { count } else { n / 2 }
    };
    let groups: Vec<i64> = items.iter().enumerate().map(|(k, i)| group(k, i.start)).collect();
    let mut from = 0;
    while from < items.len() {
        let joins = |k: usize| items.get(k).is_some_and(|i| !i.heads.is_empty() && flags(i.value) > 0) && groups.get(k) == groups.get(from);
        let to = (from..=items.len()).find(|k| !joins(*k)).unwrap_or(items.len());
        if to >= from + 2 {
            let counts: Vec<usize> = items.iter().take(to).skip(from).map(|i| flags(i.value)).collect();
            for (k, i) in items.iter_mut().take(to).skip(from).enumerate() {
                i.beams = (0..flags(i.value)).map(|level| beam_at(&counts, k, level)).collect();
            }
        }
        from = to.max(from + 1);
    }
}

fn beam_at(counts: &[usize], k: usize, level: usize) -> BeamAt {
    let has = |k: Option<usize>| k.and_then(|k| counts.get(k)).is_some_and(|c| *c > level);
    match (has(k.checked_sub(1)), has(Some(k + 1))) {
        (false, true) => BeamAt::Begin,
        (true, true) => BeamAt::Continue,
        (true, false) => BeamAt::End,
        (false, false) if k == 0 => BeamAt::Forward,
        (false, false) => BeamAt::Backward,
    }
}
