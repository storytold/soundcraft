//! Musical keys as key changes name them: a tonic with a real key signature and a major or minor scale.
//!
//! The session stores a key change as text. [`Key::parse`] reads what a person or a script writes, and the
//! `Display` form ("F# minor") is what new changes store. Sessions made before unknown text was refused may hold
//! other text; it still loads and shows as it is.

use std::fmt;

/// The tonics that have a major key signature (seven sharps or flats at most), by letter.
const MAJOR: [&str; 15] = ["C", "C#", "Db", "D", "Eb", "E", "F", "F#", "Gb", "G", "Ab", "A", "Bb", "B", "Cb"];
/// The tonics that have a minor key signature, by letter.
const MINOR: [&str; 15] = ["C", "C#", "D", "D#", "Eb", "E", "F", "F#", "G", "G#", "Ab", "A", "A#", "Bb", "B"];
/// The tonics only one of the two scales has, each with the other name of the same note.
const RESPELLED: [(&str, &str); 6] = [("Db", "C#"), ("Gb", "F#"), ("Cb", "B"), ("D#", "Eb"), ("G#", "Ab"), ("A#", "Bb")];

/// A key: its tonic and its scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    tonic: &'static str,
    minor: bool,
}

impl Default for Key {
    /// C major, the key of a session until a key change says otherwise.
    fn default() -> Self {
        Self { tonic: "C", minor: false }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.tonic, if self.minor { "minor" } else { "major" })
    }
}

impl Key {
    /// The tonics of the keys with a key signature, major or `minor`, in letter order.
    pub fn tonics(minor: bool) -> &'static [&'static str] {
        if minor { &MINOR } else { &MAJOR }
    }

    /// The key on `tonic`. A tonic without a key signature in that scale takes the other name of the same note
    /// (G# major is written Ab major); `None` when `tonic` names no note a key starts on.
    pub fn on(tonic: &str, minor: bool) -> Option<Self> {
        let find = |name: &str| Self::tonics(minor).iter().copied().find(|t| *t == name);
        let other = || RESPELLED.iter().find(|(name, _)| *name == tonic).and_then(|(_, other)| find(other));
        find(tonic).or_else(other).map(|tonic| Self { tonic, minor })
    }

    /// Reads a key such as "F# minor", "bb Major", "E♭" or "Am". A tonic alone is major.
    pub fn parse(text: &str) -> Option<Self> {
        let mut rest = text.trim().chars();
        let mut tonic = rest.next()?.to_ascii_uppercase().to_string();
        let mut scale = rest.as_str();
        for (sign, plain) in [('#', '#'), ('♯', '#'), ('b', 'b'), ('♭', 'b')] {
            if let Some(after) = scale.strip_prefix(sign) {
                tonic.push(plain);
                scale = after;
                break;
            }
        }
        let scale = scale.trim();
        let minor = match scale {
            "" | "M" => false,
            "m" => true,
            _ => match scale.to_ascii_lowercase().as_str() {
                "major" | "maj" => false,
                "minor" | "min" => true,
                _ => return None,
            },
        };
        Self::on(&tonic, minor)
    }

    pub fn tonic(self) -> &'static str {
        self.tonic
    }

    pub fn is_minor(self) -> bool {
        self.minor
    }

    /// The sharps in the key's signature, or the flats as a negative number: -7 to 7.
    pub fn sharps(self) -> i8 {
        let letter = match self.tonic.as_bytes().first() {
            Some(b'F') => -1,
            Some(b'G') => 1,
            Some(b'D') => 2,
            Some(b'A') => 3,
            Some(b'E') => 4,
            Some(b'B') => 5,
            _ => 0,
        };
        let sign = match self.tonic.as_bytes().get(1) {
            Some(b'#') => 7,
            Some(b'b') => -7,
            _ => 0,
        };
        letter + sign - if self.minor { 3 } else { 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::Key;

    #[test]
    fn a_key_reads_back_from_its_name_and_from_loose_spellings() {
        for minor in [false, true] {
            for tonic in Key::tonics(minor) {
                let key = Key::on(tonic, minor).unwrap();
                assert_eq!((key.tonic(), key.is_minor()), (*tonic, minor), "a listed tonic keeps its spelling");
                assert_eq!(Key::parse(&key.to_string()), Some(key));
            }
        }
        for (text, name) in
            [("f# MINOR", "F# minor"), (" bb Major ", "Bb major"), ("E♭", "Eb major"), ("Am", "A minor"), ("BM", "B major"), ("bm", "B minor")]
        {
            assert_eq!(Key::parse(text).map(|k| k.to_string()).as_deref(), Some(name), "{text}");
        }
        for text in ["", "H major", "C lydian", "C##", "major", "♯", "Fb major"] {
            assert_eq!(Key::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_tonic_without_a_signature_in_the_scale_takes_its_other_name() {
        for (minor, other) in [(false, true), (true, false)] {
            for tonic in Key::tonics(minor) {
                let key = Key::on(tonic, other).unwrap_or_else(|| panic!("{tonic} has a key in the other scale"));
                assert!(Key::tonics(other).contains(&key.tonic()), "{tonic} became {key}");
            }
        }
    }
}
