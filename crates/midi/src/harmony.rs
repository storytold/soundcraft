//! Scales and chords: which pitches belong to a key, how a chord is voiced, and what a set of pitches is called.

/// A scale: its id, its English name and its steps in semitones from the root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scale {
    pub id: &'static str,
    pub name: &'static str,
    pub steps: &'static [u8],
}

const fn scale(id: &'static str, name: &'static str, steps: &'static [u8]) -> Scale {
    Scale { id, name, steps }
}

pub const SCALES: [Scale; 16] = [
    scale("major", "Major", &[0, 2, 4, 5, 7, 9, 11]),
    scale("minor", "Natural Minor", &[0, 2, 3, 5, 7, 8, 10]),
    scale("harmonic_minor", "Harmonic Minor", &[0, 2, 3, 5, 7, 8, 11]),
    scale("melodic_minor", "Melodic Minor", &[0, 2, 3, 5, 7, 9, 11]),
    scale("major_pentatonic", "Major Pentatonic", &[0, 2, 4, 7, 9]),
    scale("minor_pentatonic", "Minor Pentatonic", &[0, 3, 5, 7, 10]),
    scale("blues", "Blues", &[0, 3, 5, 6, 7, 10]),
    scale("dorian", "Dorian", &[0, 2, 3, 5, 7, 9, 10]),
    scale("phrygian", "Phrygian", &[0, 1, 3, 5, 7, 8, 10]),
    scale("lydian", "Lydian", &[0, 2, 4, 6, 7, 9, 11]),
    scale("mixolydian", "Mixolydian", &[0, 2, 4, 5, 7, 9, 10]),
    scale("locrian", "Locrian", &[0, 1, 3, 5, 6, 8, 10]),
    scale("phrygian_dominant", "Phrygian Dominant", &[0, 1, 4, 5, 7, 8, 10]),
    scale("hungarian_minor", "Hungarian Minor", &[0, 2, 3, 6, 7, 8, 11]),
    scale("whole_tone", "Whole Tone", &[0, 2, 4, 6, 8, 10]),
    scale("diminished", "Diminished", &[0, 2, 3, 5, 6, 8, 9, 11]),
];

/// A scale on a root, 0 (C) to 11 (B).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub root: u8,
    pub scale: Scale,
}

impl Key {
    fn step_of(self, pitch: i32) -> u8 {
        (pitch - i32::from(self.root)).rem_euclid(12) as u8
    }

    pub fn contains(self, pitch: i32) -> bool {
        self.scale.steps.contains(&self.step_of(pitch))
    }

    pub fn is_root(self, pitch: i32) -> bool {
        self.step_of(pitch) == 0
    }

    /// `pitch` moved into the key: on in the direction of `towards`, or to the nearest pitch when that is 0, the lower
    /// one of two as near. A pitch of the key stays, and so does one with nowhere to go in 0–127.
    pub fn snap(self, pitch: u8, towards: i64) -> u8 {
        let at = i32::from(pitch);
        if self.contains(at) {
            return pitch;
        }
        let order: [i32; 2] = if towards > 0 { [1, 0] } else { [-1, if towards < 0 { 0 } else { 1 }] };
        let fits = |p: i32| (0..=127).contains(&p) && self.contains(p);
        let near = |sides: &[i32]| (1..12).flat_map(|d| sides.iter().map(move |s| at + d * s)).find(|p| fits(*p));
        let sides: Vec<i32> = order.into_iter().filter(|s| *s != 0).collect();
        // At the end of the range the other side is better than a wrong note.
        near(&sides).or_else(|| near(&[-1, 1])).and_then(|p| u8::try_from(p).ok()).unwrap_or(pitch)
    }

    /// The chord of `notes` thirds the key builds on `pitch`, in semitones from it.
    pub fn stack(self, pitch: u8, notes: usize) -> Vec<u8> {
        let at = i32::from(self.snap(pitch, 0));
        let above: Vec<i32> = (at..=at + 48).filter(|p| self.contains(*p)).collect();
        above.iter().step_by(2).take(notes).filter_map(|p| u8::try_from(p - at).ok()).collect()
    }
}

/// A chord type: its id, what follows the root in its name, and its notes in semitones from the root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChordType {
    pub id: &'static str,
    pub suffix: &'static str,
    pub steps: &'static [u8],
}

const fn chord(id: &'static str, suffix: &'static str, steps: &'static [u8]) -> ChordType {
    ChordType { id, suffix, steps }
}

pub const CHORD_TYPES: [ChordType; 20] = [
    chord("major", "", &[0, 4, 7]),
    chord("minor", "m", &[0, 3, 7]),
    chord("7", "7", &[0, 4, 7, 10]),
    chord("maj7", "maj7", &[0, 4, 7, 11]),
    chord("m7", "m7", &[0, 3, 7, 10]),
    chord("sus2", "sus2", &[0, 2, 7]),
    chord("sus4", "sus4", &[0, 5, 7]),
    chord("7sus4", "7sus4", &[0, 5, 7, 10]),
    chord("6", "6", &[0, 4, 7, 9]),
    chord("m6", "m6", &[0, 3, 7, 9]),
    chord("dim", "dim", &[0, 3, 6]),
    chord("dim7", "dim7", &[0, 3, 6, 9]),
    chord("m7b5", "m7b5", &[0, 3, 6, 10]),
    chord("mmaj7", "m(maj7)", &[0, 3, 7, 11]),
    chord("aug", "aug", &[0, 4, 8]),
    chord("add9", "add9", &[0, 4, 7, 14]),
    chord("9", "9", &[0, 4, 7, 10, 14]),
    chord("maj9", "maj9", &[0, 4, 7, 11, 14]),
    chord("m9", "m9", &[0, 3, 7, 10, 14]),
    chord("power", "5", &[0, 7]),
];

const ROOTS: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];

/// The name of a pitch class, as chord names write it.
pub fn root_name(pitch_class: u8) -> &'static str {
    ROOTS.get(usize::from(pitch_class % 12)).copied().unwrap_or("C")
}

/// The names of a chord's root and of another note in its bass, spelled as the chord is written: E/G#, not E/Ab, and G#m, but
/// Ab and Gm/Bb.
fn spelled(root: u8, suffix: &str, bass: u8) -> (&'static str, &'static str) {
    let minor = (suffix.starts_with('m') && !suffix.starts_with("maj")) || suffix.starts_with("dim");
    let root_text = match (root % 12, minor) {
        (1, false) => "Db",
        (8, true) => "G#",
        _ => root_name(root),
    };
    let sharp = if minor { matches!(root % 12, 1 | 4 | 6 | 8 | 9 | 11) } else { matches!(root % 12, 2 | 4 | 6 | 7 | 9 | 11) };
    let bass_text = match (bass % 12, sharp) {
        (1, false) => "Db",
        (3, true) => "D#",
        (6, false) => "Gb",
        (8, true) => "G#",
        (10, true) => "A#",
        _ => root_name(bass),
    };
    (root_text, bass_text)
}

/// The pitches of a chord on `root`: its `inversion` lowest notes an octave up, and with `open` every second note of what
/// results an octave up as well. Pitches past 127 are left out.
pub fn voicing(root: u8, steps: &[u8], inversion: usize, open: bool) -> Vec<u8> {
    let mut notes: Vec<i32> = steps.iter().map(|s| i32::from(root) + i32::from(*s)).collect();
    notes.sort_unstable();
    for _ in 0..inversion.min(notes.len().saturating_sub(1)) {
        let low = notes.remove(0);
        // Above what is left, so an inverted ninth does not land inside the chord.
        let top = notes.last().copied().unwrap_or(low);
        let mut up = low + 12;
        while up <= top - 12 {
            up += 12;
        }
        notes.push(up);
        notes.sort_unstable();
    }
    if open {
        notes.iter_mut().skip(1).step_by(2).for_each(|n| *n += 12);
        notes.sort_unstable();
    }
    notes.dedup();
    notes.into_iter().filter_map(|n| u8::try_from(n).ok()).filter(|n| *n <= 127).collect()
}

/// What `pitches` are called together, when they are exactly a chord known here, whatever the octave each is in. Of two
/// names for the same notes, the one on the lowest note is taken; otherwise the lowest note follows a slash.
pub fn chord_of(pitches: impl IntoIterator<Item = u8>) -> Option<String> {
    let (mut set, mut lowest) = (0u16, u8::MAX);
    for p in pitches {
        set |= 1 << (p % 12);
        lowest = lowest.min(p);
    }
    if set.count_ones() < 2 {
        return None;
    }
    let bass = lowest % 12;
    let is = |root: u8, c: &ChordType| c.steps.iter().fold(0u16, |m, s| m | 1 << ((root + s) % 12)) == set;
    let on = |root: u8| CHORD_TYPES.iter().find(|c| is(root, c)).map(|c| (root, c.suffix));
    let (root, suffix) = on(bass).or_else(|| (0..12).find_map(on))?;
    let (root_text, bass_text) = spelled(root, suffix, bass);
    Some(if root == bass { format!("{root_text}{suffix}") } else { format!("{root_text}{suffix}/{bass_text}") })
}

/// A bar to look for chords in: where it begins and ends, and the length of a beat, in ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarSpan {
    pub start: i64,
    pub end: i64,
    pub beat: i64,
}

/// The chords `notes`, sorted by start, make in `bars`: `(start, end, name)`. Each bar is looked at beat by beat, then, if no
/// beat holds a whole chord (an arpeggio), by halves, then as one. A chord lasts to the next one or to its bar's end.
pub fn chords_in(notes: &[crate::Note], bars: &[BarSpan]) -> Vec<(i64, i64, String)> {
    let longest = notes.iter().map(|n| n.length).max().unwrap_or(0);
    let named = |a: i64, b: i64| {
        let from = notes.partition_point(|n| n.start.saturating_add(longest) <= a);
        // What only touches the window, a late release or an early start, isn't part of its chord.
        let heard = |n: &&crate::Note| {
            let part = n.end().min(b).saturating_sub(n.start.max(a));
            part > 0 && (part >= (b - a) / 6 || part.saturating_mul(2) >= n.length)
        };
        let pitches: Vec<u8> = notes.iter().skip(from).take_while(|n| n.start < b).filter(heard).map(|n| n.pitch).collect();
        let classes = pitches.iter().fold(0u16, |m, p| m | 1 << (p % 12)).count_ones();
        if classes < 3 { None } else { chord_of(pitches) }
    };
    let mut out: Vec<(i64, i64, String)> = Vec::new();
    for bar in bars {
        let whole = bar.end.saturating_sub(bar.start);
        let beat = bar.beat.max(1);
        let sizes = [beat, whole / 2, whole];
        let found = sizes.into_iter().filter(|w| *w >= beat).find_map(|w| {
            let count = whole / w;
            let parts: Vec<_> =
                (0..count).filter_map(|i| named(bar.start + i * w, bar.start + (i + 1) * w).map(|n| (bar.start + i * w, n))).collect();
            (!parts.is_empty()).then_some(parts)
        });
        for (start, name) in found.unwrap_or_default() {
            if let Some(last) = out.last_mut().filter(|l| l.1 > start || (l.1 == start && l.2 == name)) {
                if last.2 == name {
                    last.1 = bar.end;
                    continue;
                }
                last.1 = start;
            }
            out.push((start, bar.end, name));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(root: u8, id: &str) -> Key {
        Key { root, scale: *SCALES.iter().find(|s| s.id == id).unwrap() }
    }

    #[test]
    fn a_note_goes_to_the_key_the_way_it_was_moved() {
        let c = key(0, "major");
        assert_eq!((c.snap(61, 0), c.snap(61, 1), c.snap(61, -1), c.snap(62, 1)), (60, 62, 60, 62));
        assert_eq!(key(0, "major_pentatonic").snap(66, 0), 67, "the nearest, not the lower");
        assert_eq!(key(1, "major").snap(127, 1), 126, "back when there is nothing further on");
        for root in 0..12 {
            for s in SCALES {
                let k = Key { root, scale: s };
                assert!((0..=127).all(|p| k.contains(i32::from(k.snap(p, 0)))), "{root} {}", s.id);
            }
        }
    }

    #[test]
    fn the_key_builds_its_own_chords() {
        let c = key(0, "major");
        let names: Vec<String> = [60, 62, 64, 65, 67, 69, 71].map(|p| chord_of(c.stack(p, 3).iter().map(|s| p + s)).unwrap()).into();
        assert_eq!(names, ["C", "Dm", "Em", "F", "G", "Am", "Bdim"]);
        assert_eq!(chord_of(c.stack(67, 4).iter().map(|s| 67 + s)).as_deref(), Some("G7"));
    }

    #[test]
    fn chords_are_found_struck_together_or_one_note_at_a_time() {
        let note = |pitch, start, length| crate::Note { pitch, velocity: 90, release_velocity: 64, channel: 0, start, length };
        let bars = |n: i64| (0..n).map(|i| BarSpan { start: i * 3840, end: (i + 1) * 3840, beat: 960 }).collect::<Vec<_>>();
        let struck = |at: i64, len: i64, pitches: &[u8]| pitches.iter().map(|p| note(*p, at, len)).collect::<Vec<_>>();
        // C for half a bar, then G; Am all through the second bar, held over by a hair.
        let notes = [struck(0, 1900, &[60, 64, 67]), struck(1920, 1900, &[59, 62, 67]), struck(3840, 3900, &[57, 60, 64])].concat();
        let found = chords_in(&notes, &bars(3));
        assert_eq!(found, [(0, 1920, "C".into()), (1920, 3840, "G/B".into()), (3840, 7680, "Am".into())]);
        // An arpeggio over a bar, and a melody that is no chord.
        let arpeggio: Vec<_> = [48, 52, 55, 59].iter().enumerate().map(|(i, p)| note(*p, i as i64 * 960, 900)).collect();
        assert_eq!(chords_in(&arpeggio, &bars(1)), [(0, 3840, "Cmaj7".into())]);
        assert_eq!(chords_in(&[note(60, 0, 900), note(62, 960, 900)], &bars(1)), []);
        // The same chord again is one stretch.
        let twice = [struck(0, 900, &[60, 64, 67]), struck(1920, 900, &[60, 64, 67]), struck(3840, 900, &[60, 64, 67])].concat();
        assert_eq!(chords_in(&twice, &bars(2)), [(0, 7680, "C".into())]);
    }

    #[test]
    fn every_type_is_recognised_in_each_position() {
        for c in CHORD_TYPES {
            for inversion in 0..c.steps.len() {
                for open in [false, true] {
                    let notes = voicing(48, c.steps, inversion, open);
                    assert_eq!(notes.len(), c.steps.len(), "{} {inversion} {open}: {notes:?}", c.id);
                    assert!(chord_of(notes.iter().copied()).is_some(), "{} {inversion} {open}", c.id);
                }
            }
            assert_eq!(chord_of(voicing(48, c.steps, 0, false)), Some(format!("C{}", c.suffix)), "{}", c.id);
        }
        assert_eq!(voicing(60, &[0, 4, 7], 1, false), [64, 67, 72]);
        for (notes, name) in [([52, 55, 60], "C/E"), ([56, 59, 64], "E/G#"), ([56, 59, 63], "G#m"), ([56, 60, 63], "Ab"), ([58, 62, 67], "Gm/Bb")] {
            assert_eq!(chord_of(notes).as_deref(), Some(name));
        }
        assert_eq!(chord_of([60, 61, 62]), None);
        assert_eq!(chord_of([60, 72]), None);
        assert_eq!(voicing(125, &[0, 4, 7], 0, false), [125], "what is past the range is left out");
    }
}
