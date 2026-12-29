//! Keys: which one, how each pitch is spelled in it, and which notes need a sign.

use super::{Bar, Played, Voice};
use soundcraft_model::Session;
use std::collections::BTreeMap;

/// A key signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Key {
    /// Sharps, or flats when negative: -7 to 7.
    pub fifths: i32,
    pub minor: bool,
}

/// The major keys from seven flats to seven sharps, with the minor key of each signature.
pub const NAMES: [(&str, &str); 15] = [
    ("Cb", "Ab"),
    ("Gb", "Eb"),
    ("Db", "Bb"),
    ("Ab", "F"),
    ("Eb", "C"),
    ("Bb", "G"),
    ("F", "D"),
    ("C", "A"),
    ("G", "E"),
    ("D", "B"),
    ("A", "F#"),
    ("E", "C#"),
    ("B", "G#"),
    ("F#", "D#"),
    ("C#", "A#"),
];

impl Key {
    /// Reads "C major", "F# minor", "Bbm" and the like.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().replace('♯', "#").replace('♭', "b");
        let mut letters = text.chars();
        let first = letters.next()?.to_ascii_uppercase();
        let rest = letters.as_str();
        let (sign, rest) = match rest.chars().next() {
            Some(c @ ('#' | 'b')) => (Some(c), rest.get(1..).unwrap_or_default()),
            _ => (None, rest),
        };
        let rest = rest.trim().to_lowercase();
        let minor = rest.starts_with("min") || rest == "m";
        let tonic: String = std::iter::once(first).chain(sign).collect();
        let found = |names: &(&str, &str)| (if minor { names.1 } else { names.0 }) == tonic;
        // Keys no signature is written for, such as G# major, are written as the one that sounds the same.
        let same = match (tonic.as_str(), minor) {
            ("G#", false) => Some(-4),
            ("D#", false) => Some(-3),
            ("A#", false) => Some(-2),
            ("Db", true) => Some(4),
            ("Gb", true) => Some(3),
            ("Cb", true) => Some(5),
            _ => None,
        };
        let fifths = same.or_else(|| NAMES.iter().position(found).map(|i| i as i32 - 7))?;
        Some(Self { fifths, minor })
    }

    /// The letter (0 for C), the alteration and the octave of a pitch in this key.
    pub(super) fn spell(self, pitch: u8) -> (u8, i8, i32) {
        let pitch = i32::from(pitch);
        // Places on the line of fifths (0 for C, 1 for G): twelve in a row, around the key's own seven.
        let at = (self.fifths - 3..self.fifths + 9).find(|t| (t * 7).rem_euclid(12) == pitch % 12).unwrap_or(0);
        const LETTERS: [u8; 7] = [3, 0, 4, 1, 5, 2, 6];
        let step = LETTERS.get((at + 1).rem_euclid(7) as usize).copied().unwrap_or(0);
        let alter = (at + 1).div_euclid(7);
        ((step), alter as i8, (pitch - alter).div_euclid(12) - 1)
    }

    /// What the signature does to a letter.
    pub fn alters(self, step: u8) -> i8 {
        const SHARPS: [u8; 7] = [3, 0, 4, 1, 5, 2, 6];
        let place = SHARPS.iter().position(|s| *s == step).unwrap_or(0) as i32;
        if self.fifths > place {
            1
        } else if -self.fifths > 6 - place {
            -1
        } else {
            0
        }
    }
}

/// Gives each measure the session's key there; without one in the session, the key its notes suggest.
pub(super) fn give<'a>(s: &Session, bars: &mut [Bar], notes: impl Iterator<Item = &'a Played>) {
    if s.key_signatures.is_empty() {
        let mut heard = [0.0f64; 12];
        for n in notes {
            if let Some(h) = heard.get_mut(usize::from(n.pitch % 12)) {
                *h += (n.end - n.start).min(400) as f64;
            }
        }
        let key = suggested(&heard);
        bars.iter_mut().for_each(|b| b.key = key);
        return;
    }
    for b in bars {
        let at = s.tempo.tick_to_samples((b.start + b.length / 2) * super::UNIT, s.sample_rate);
        let here = s.key_signatures.iter().filter(|(from, _)| *from <= at).max_by_key(|(from, _)| *from);
        b.key = here.and_then(|(_, k)| Key::parse(k)).unwrap_or_default();
    }
}

/// The key whose degrees are heard most as they usually are (the profiles measured by Krumhansl and Kessler).
fn suggested(heard: &[f64; 12]) -> Key {
    const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
    const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
    if heard.iter().sum::<f64>() <= 0.0 {
        return Key::default();
    }
    let likeness = |tonic: usize, profile: &[f64; 12]| {
        let mean = |v: &[f64; 12]| v.iter().sum::<f64>() / 12.0;
        let (mh, mp) = (mean(heard), mean(profile));
        let (mut both, mut h2, mut p2) = (0.0, 0.0, 0.0);
        for (i, p) in profile.iter().enumerate() {
            let h = heard.get((i + tonic) % 12).copied().unwrap_or(0.0) - mh;
            both += h * (p - mp);
            h2 += h * h;
            p2 += (p - mp) * (p - mp);
        }
        both / (h2 * p2).sqrt().max(1e-9)
    };
    let mut best = (f64::MIN, Key::default());
    for tonic in 0..12usize {
        // The signature with the fewer signs, from five flats to six sharps.
        let major = (-5..=6).find(|f: &i32| (f * 7).rem_euclid(12) == tonic as i32).unwrap_or(0);
        let relative = (-5..=6).find(|f: &i32| (f * 7 + 9).rem_euclid(12) == tonic as i32).unwrap_or(0);
        for (l, key) in
            [(likeness(tonic, &MAJOR), Key { fifths: major, minor: false }), (likeness(tonic, &MINOR), Key { fifths: relative, minor: true })]
        {
            if l > best.0 {
                best = (l, key);
            }
        }
    }
    best.1
}

/// Spells the notes of one staff in a measure, and puts signs where the reader needs them.
pub(super) fn sign(key: Key, voices: &mut [Voice]) {
    let mut order: Vec<(i64, usize, usize)> =
        voices.iter().enumerate().flat_map(|(v, voice)| voice.items.iter().enumerate().map(move |(i, item)| (item.start, v, i))).collect();
    order.sort_unstable();
    let mut now: BTreeMap<(u8, i32), i8> = BTreeMap::new();
    for (_, v, i) in order {
        let Some(item) = voices.get_mut(v).and_then(|v| v.items.get_mut(i)) else { continue };
        for h in &mut item.heads {
            (h.step, h.alter, h.octave) = key.spell(h.pitch);
        }
        // Two on one line of the same chord, such as F and F sharp: the higher is spelled a letter up.
        for k in 1..item.heads.len() {
            let below = item.heads.get(k - 1).map(|h| (h.step, h.octave));
            if let Some(h) = item.heads.get_mut(k)
                && below == Some((h.step, h.octave))
                && let Some(up) = respelled(h.pitch, h.step)
            {
                (h.step, h.alter, h.octave) = up;
            }
        }
        for h in &mut item.heads {
            let place = (h.step, h.octave);
            let was = now.get(&place).copied().unwrap_or_else(|| key.alters(h.step));
            // A tied note keeps the sign of the one it goes on from.
            h.sign = (was != h.alter && !h.tie_stop).then_some(h.alter);
            if !h.tie_stop {
                now.insert(place, h.alter);
            }
        }
    }
}

/// A pitch written on the letter after `step`.
fn respelled(pitch: u8, step: u8) -> Option<(u8, i8, i32)> {
    const PITCHES: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
    let up = (step + 1) % 7;
    let natural = *PITCHES.get(usize::from(up))?;
    let alter = (i32::from(pitch) - natural + 6).rem_euclid(12) - 6;
    (alter.abs() <= 2).then(|| (up, alter as i8, (i32::from(pitch) - alter).div_euclid(12) - 1))
}
