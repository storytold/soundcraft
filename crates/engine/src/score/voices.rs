//! Which clef, staff and voice each note goes to.

use super::rhythm::{Beat, Chord, beat_at};
use super::{Clefs, Played, QUARTER, Voice};

/// Middle C, between the two staves of a piano.
const MIDDLE: i64 = 60;

/// The clef that suits a track's name and notes.
pub(super) fn clefs(name: &str, notes: &[Played]) -> Clefs {
    let name = name.to_lowercase();
    if notes.is_empty() {
        return if name.contains("bass") { Clefs::BassDown } else { Clefs::Treble };
    }
    let share = |f: &dyn Fn(&Played) -> bool| notes.iter().filter(|n| f(n)).count() * 100 / notes.len();
    let low = share(&|n| i64::from(n.pitch) < MIDDLE - 5);
    let high = share(&|n| i64::from(n.pitch) > MIDDLE + 4);
    if name.contains("guit") && low + high > 0 && share(&|n| n.pitch < 40) < 10 {
        Clefs::TrebleDown
    } else if name.contains("bass") && high < 20 {
        Clefs::BassDown
    } else if low >= 10 && high >= 10 {
        Clefs::Piano
    } else if low > high {
        Clefs::Bass
    } else {
        Clefs::Treble
    }
}

/// Shares the notes between the staves. What starts together stays in one hand when a hand can hold it.
pub(super) fn staves(notes: Vec<Played>, clefs: Clefs) -> Vec<Vec<Played>> {
    if clefs.staves() == 1 {
        return vec![notes];
    }
    let (mut upper, mut lower) = (Vec::new(), Vec::new());
    for group in notes.chunk_by(|a, b| b.start - a.start < QUARTER / 8) {
        let mut sorted: Vec<&Played> = group.iter().collect();
        sorted.sort_by_key(|n| n.pitch);
        let pitches: Vec<i64> = sorted.iter().map(|n| i64::from(n.pitch)).collect();
        let (first, last) = (pitches.first().copied().unwrap_or(MIDDLE), pitches.last().copied().unwrap_or(MIDDLE));
        let split = if last - first <= 12 {
            if (first + last) / 2 >= MIDDLE { 0 } else { sorted.len() }
        } else {
            // At the widest gap, one near middle C before others.
            let gap = |k: &usize| pitches.get(*k).zip(pitches.get(k - 1)).map_or(0, |(b, a)| (b - a) * 3 - ((a + b) / 2 - MIDDLE).abs());
            (1..sorted.len()).max_by_key(gap).unwrap_or(0)
        };
        lower.extend(sorted.iter().take(split).copied().copied());
        upper.extend(sorted.iter().skip(split).copied().copied());
    }
    for hand in [&mut upper, &mut lower] {
        hand.sort_by_key(|n: &Played| (n.start, n.pitch));
    }
    vec![upper, lower]
}

/// The two voices of a staff. Gaps too short to be meant as rests are closed.
pub(super) fn split(notes: &[Played], beats: &[Beat]) -> [Vec<Chord>; 2] {
    let mut voices: [Vec<Chord>; 2] = [Vec::new(), Vec::new()];
    let mut sorted: Vec<Played> = notes.to_vec();
    sorted.sort_by_key(|n| (n.start, n.pitch));
    let mut groups = sorted.chunk_by(|a, b| a.start == b.start).peekable();
    while let Some(group) = groups.next() {
        let next = groups.peek().and_then(|g| g.first()).map(|n| n.start);
        let start = group.first().map_or(0, |n| n.start);
        let mut short = Chord { start, end: 0, notes: Vec::new() };
        let mut held = short.clone();
        for n in group {
            if short.notes.iter().chain(&held.notes).any(|m| m.pitch == n.pitch) {
                // Twice the same one: one head shows both, for the longer.
                let c = if held.notes.iter().any(|m| m.pitch == n.pitch) { &mut held } else { &mut short };
                c.end = c.end.max(n.end);
                continue;
            }
            let end = written_end(*n, next, beats);
            let c = if next.is_some_and(|next| end > next) { &mut held } else { &mut short };
            c.end = c.end.max(end);
            c.notes.push(*n);
        }
        // Both at once: the higher ones in the first voice.
        let mean = |c: &Chord| c.notes.iter().map(|n| i64::from(n.pitch)).sum::<i64>() / c.notes.len().max(1) as i64;
        let mut both: Vec<Chord> = [short, held].into_iter().filter(|c| !c.notes.is_empty()).collect();
        both.sort_by_key(|c| std::cmp::Reverse(mean(c)));
        for c in both {
            place(&mut voices, c);
        }
    }
    voices
}

/// Where a note ends on the page: at the next one when it is held almost until then, or a little past it.
fn written_end(n: Played, next: Option<i64>, beats: &[Beat]) -> i64 {
    let beat = beat_at(beats, n.end - 1).map_or(n.end, |b| b.start + b.length);
    let to = next.map_or(beat, |next| next.min(beat.max(n.end)).max(n.start + 1));
    let whole = to - n.start;
    if let Some(next) = next
        && n.end > next
        && n.end - next <= (QUARTER / 4).min((next - n.start) / 3)
    {
        return next;
    }
    let gap = to - n.end;
    // Nothing says how long the last one was meant to be but itself.
    let share = if next.is_some_and(|next| next == to) { 3 } else { 4 };
    if gap > 0 && (gap * share <= whole || (share == 3 && gap <= QUARTER / 4)) && whole <= QUARTER * 4 { to } else { n.end }
}

fn place(voices: &mut [Vec<Chord>; 2], c: Chord) {
    let free = |v: &Vec<Chord>| v.last().is_none_or(|l| l.end <= c.start);
    let [first, second] = voices;
    if free(first) {
        first.push(c);
    } else if free(second) {
        second.push(c);
    } else {
        // More at once than two voices show: the one that would end first ends here.
        let sooner = |v: &Vec<Chord>| v.last().map_or(0, |l| l.end);
        let started = |v: &Vec<Chord>| v.last().is_some_and(|l| l.start == c.start);
        let v = if (sooner(second) < sooner(first) && !started(second)) || started(first) { second } else { first };
        match v.last_mut() {
            Some(l) if l.start == c.start => {
                l.end = l.end.max(c.end);
                l.notes.extend(c.notes);
            }
            Some(l) => {
                l.end = c.start;
                v.push(c);
            }
            None => v.push(c),
        }
    }
}

/// In a measure with two voices, the first is the higher one: its stems go up. The voice whose rests are written stays that one.
pub(super) fn upper_first(voices: &mut [Voice]) {
    let mean = |v: &Voice| {
        let p: Vec<i64> = v.items.iter().flat_map(|i| &i.heads).map(|h| i64::from(h.pitch)).collect();
        (!p.is_empty()).then(|| p.iter().sum::<i64>() / p.len() as i64)
    };
    if let [a, b] = voices
        && let (Some(x), Some(y)) = (mean(a), mean(b))
        && y > x
    {
        std::mem::swap(&mut a.items, &mut b.items);
        std::mem::swap(&mut a.number, &mut b.number);
    }
}
